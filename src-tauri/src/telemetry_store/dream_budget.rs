//! Local-day admission for Dreaming requests only. No prompt, response, URL or
//! credential enters this ledger. An interrupted attempt keeps its reservation.
use super::{dream_health, TelemetryStore};
use crate::llm_trace::TokenUsage;
use crate::memory_dreaming::{DreamingConfig, DREAMING_CONFIG_KEY};
use crate::provider_catalog::ProviderConfig;
use chrono::{Local, NaiveDate, TimeZone};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

const MILLION: u128 = 1_000_000;

/// A zero limit is uncapped. Missing settings or fields must not opt users into a cap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DailyBudget {
    pub calls: u32,
    pub tokens: u64,
    /// Monetary values are integer millionths of USD. Rates are per 1M tokens.
    pub cost_micros: u64,
    pub input_micros: u64,
    pub output_micros: u64,
}

impl DailyBudget {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.calls > 1_000_000 || self.tokens > 1_000_000_000_000
            || [self.cost_micros, self.input_micros, self.output_micros].into_iter().any(|v| v > 1_000_000_000_000) {
            return Err("每日预算或单价超过可设置范围".into());
        }
        if (self.input_micros == 0) != (self.output_micros == 0) {
            return Err("请同时填写输入、输出单价，或均填 0 使用目录价格".into());
        }
        Ok(())
    }

    fn rates(self) -> Option<Rates> {
        (self.input_micros > 0 && self.output_micros > 0).then_some(Rates {
            input: self.input_micros, output: self.output_micros, cached: self.input_micros,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyPause {
    pub day: NaiveDate,
    pub reason: String,
    pub limits: DailyBudget,
    pub required_tokens: u64,
    pub required_micros: Option<u64>,
    /// Keep only the prompt estimate; the output allowance can change on resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
}

impl DailyPause {
    pub(crate) fn blocks(&self, day: NaiveDate, limits: DailyBudget) -> bool {
        self.day == day && self.limits == limits
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct DailyUsage {
    pub day: NaiveDate,
    pub reset_at: String,
    pub calls: u64,
    pub tokens: u64,
    pub cost_micros: u64,
    pub unpriced_calls: u64,
    pub estimated_calls: u64,
}

#[derive(Clone, Copy, Debug)]
struct Rates { input: u64, output: u64, cached: u64 }

impl Rates {
    fn charge(self, input: u64, output: u64, cached: u64) -> u64 {
        let cached = cached.min(input);
        let scaled = u128::from(input - cached) * u128::from(self.input)
            + u128::from(output) * u128::from(self.output) + u128::from(cached) * u128::from(self.cached);
        scaled.div_ceil(MILLION).min(i64::MAX as u128) as u64
    }
}

fn catalog_rates(conn: &Connection, providers: &[ProviderConfig], provider: &str, model: &str) -> Option<Rates> {
    if provider.trim().is_empty() || model.trim().is_empty() { return None; }
    // Analytics normalization can guess by prefix or take the first global
    // alias. A spending decision needs an exact pair or a single alias owned
    // by the selected provider, counting even competing rows without prices.
    let price = crate::pricing::lookup_price(conn, providers, provider, model).0.or_else(|| {
        let canonical: String = conn.query_row(
            "SELECT min(model_id) FROM model_catalog AS m
             WHERE provider_id=?1 AND (model_id=?2 OR EXISTS (
                SELECT 1 FROM json_each(CASE WHEN json_valid(m.aliases) THEN m.aliases ELSE '[]' END) a
                WHERE typeof(a.key)='integer' AND a.type='text' AND a.value=?2 COLLATE NOCASE
             )) HAVING count(*)=1",
            params![provider, model], |row| row.get(0),
        ).ok()?;
        crate::pricing::lookup_price(conn, providers, provider, &canonical).0
    })?;
    let multiplier = providers.iter().find(|p| p.id == provider).map_or(1.0, |p| p.cost_multiplier);
    if !multiplier.is_finite() || multiplier <= 0.0 { return None; }
    let to_micros = |rate: f64| {
        let scaled = rate * multiplier * MILLION as f64;
        (scaled.is_finite() && scaled > 0.0 && scaled <= 1e12).then(|| scaled.ceil() as u64)
    };
    let input = to_micros(price.input_per_mtok)?;
    Some(Rates { input, output: to_micros(price.output_per_mtok)?,
        cached: price.cache_read_per_mtok.and_then(to_micros).unwrap_or(input) })
}

pub(super) fn initialize(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS memory_dream_attempts (
            attempt_id INTEGER PRIMARY KEY AUTOINCREMENT, day TEXT NOT NULL,
            input_tokens INTEGER NOT NULL, output_tokens INTEGER NOT NULL, cost_micros INTEGER,
            estimated INTEGER NOT NULL DEFAULT 1, settled INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS idx_memory_dream_attempt_day ON memory_dream_attempts(day);"
    ).map_err(|e| e.to_string())
}

fn next_reset(day: NaiveDate) -> Result<String, String> {
    let start = day.succ_opt().and_then(|next| next.and_hms_opt(0, 0, 0)).ok_or("无法计算预算重置时间")?;
    // Midnight itself may be missing or ambiguous in the local time zone.
    (0..=1440).find_map(|minutes| Local.from_local_datetime(&(start + chrono::Duration::minutes(minutes))).earliest())
        .map(|at| at.to_rfc3339()).ok_or_else(|| "无法计算预算重置时间".into())
}

fn usage_on(conn: &Connection, day: NaiveDate, limits: DailyBudget) -> Result<DailyUsage, String> {
    let (calls, tokens, mut cost, mut unknown, estimated, unknown_in, unknown_out): (u64,u64,u64,u64,u64,u64,u64) = conn.query_row(
        "SELECT count(*),coalesce(sum(input_tokens+output_tokens),0),coalesce(sum(cost_micros),0),
          count(*) FILTER (WHERE cost_micros IS NULL),coalesce(sum(estimated),0),
          coalesce(sum(input_tokens) FILTER (WHERE cost_micros IS NULL),0),
          coalesce(sum(output_tokens) FILTER (WHERE cost_micros IS NULL),0)
         FROM memory_dream_attempts WHERE day=?1", [day.to_string()],
        |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?)),
    ).map_err(|e| e.to_string())?;
    // A user can supply a uniform estimate for earlier unpriced calls without
    // repricing requests that already had a known rate at admission time.
    if let Some(rates) = limits.rates() {
        cost = cost.saturating_add(rates.charge(unknown_in, unknown_out, 0));
        unknown = 0;
    }
    Ok(DailyUsage { day, reset_at: next_reset(day)?, calls, tokens, cost_micros: cost,
        unpriced_calls: unknown, estimated_calls: estimated })
}

/// Shared by the read-only resume check and the authoritative reservation.
fn check_admission(usage: &DailyUsage, limits: DailyBudget, rates: Option<Rates>, input: u64, output: u64)
    -> Result<(u64, Option<u64>), DailyPause> {
    let required_tokens = input.saturating_add(output);
    let required_micros = rates.map(|rates| rates.charge(input, output, 0).max(rates.charge(input, output, input)));
    let reason = if limits.calls > 0 && usage.calls >= u64::from(limits.calls) { "calls" }
        else if limits.tokens > 0 && usage.tokens.saturating_add(required_tokens) > limits.tokens { "tokens" }
        else if limits.cost_micros > 0 && (usage.unpriced_calls > 0 || required_micros.is_none()) { "price" }
        else if limits.cost_micros > 0 && usage.cost_micros.saturating_add(required_micros.unwrap_or(0)) > limits.cost_micros { "cost" }
        else { return Ok((required_tokens, required_micros)); };
    Err(DailyPause { day: usage.day, reason: reason.into(), limits, required_tokens, required_micros, input_tokens: Some(input) })
}

pub(crate) enum Admission { Granted(Reservation), Paused(DailyPause) }

pub(crate) struct Reservation {
    store: TelemetryStore,
    attempt_id: i64,
    held_micros: Option<u64>,
    run_id: String,
    rates: Option<Rates>,
    input: u64,
    output: u64,
}

impl Reservation {
    /// Only release when we know no request was started. Timeout and task
    /// cancellation *after* dispatch are ambiguous and retain the estimate.
    pub(crate) fn release(self) -> Result<(), String> {
        let mut conn = self.store.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        dream_health::ensure_effects(&tx)?;
        let removed = tx.execute("DELETE FROM memory_dream_attempts WHERE attempt_id=?1 AND settled=0", [self.attempt_id])
            .map_err(|e| e.to_string())?;
        if removed != 0 {
            tx.execute("UPDATE memory_dream_effects SET calls=calls-1, tokens=tokens-?2, cost_micros=cost_micros-?3,
                estimated=estimated-1, unpriced=unpriced-?4 WHERE dream_id=?1",
                params![self.run_id, self.input + self.output, self.held_micros.unwrap_or(0), self.held_micros.is_none()])
                .map_err(|e| e.to_string())?;
            tx.execute("UPDATE memory_dream_runs SET llm_calls=max(0,llm_calls-1) WHERE id=?1", [&self.run_id])
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub(crate) fn settle(self, usage: &TokenUsage) -> Result<(), String> {
        let total = usage.total_tokens.unwrap_or_default();
        let (mut input, mut output, mut estimated) = match (usage.input_tokens, usage.output_tokens) {
            (Some(i), Some(o)) if i > 0 || o > 0 => (i, o, false),
            (Some(i), None) if total >= i && total != 0 => (i, total - i, false),
            (None, Some(o)) if total >= o && total != 0 => (total - o, o, false),
            (None, None) if total > 0 => (0, 0, true),
            _ => (self.input.max(usage.input_tokens.unwrap_or(0)), self.output.max(usage.output_tokens.unwrap_or(0)), true),
        };
        let extra = total.saturating_sub(input.saturating_add(output));
        if extra != 0 {
            estimated = true;
            if self.rates.is_some_and(|rates| rates.input > rates.output) { input += extra; } else { output += extra; }
        }
        let charge = self.rates.map(|rates| rates.charge(input, output, usage.cached_input_tokens.unwrap_or(0)));
        let mut conn = self.store.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        dream_health::ensure_effects(&tx)?;
        let changed = tx.execute("UPDATE memory_dream_attempts SET input_tokens=?2,output_tokens=?3,cost_micros=?4,
            estimated=?5,settled=1 WHERE attempt_id=?1 AND settled=0",
            params![self.attempt_id, input, output, charge, estimated]).map_err(|e| e.to_string())?;
        if changed != 1 { return Err("无法结算本次梦境用量，已停止后续请求".into()); }
        // Price availability does not change between admission and settlement.
        tx.execute("UPDATE memory_dream_effects SET tokens=tokens-?2+?3, cost_micros=cost_micros-?4+?5,
            estimated=estimated-1+?6 WHERE dream_id=?1", params![self.run_id, self.input + self.output,
                input.saturating_add(output), self.held_micros.unwrap_or(0), charge.unwrap_or(0), estimated])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }
}

impl TelemetryStore {
    pub(crate) fn dream_daily_usage(&self, limits: DailyBudget) -> Result<DailyUsage, String> {
        self.with_read_connection(|conn| usage_on(conn, Local::now().date_naive(), limits))
    }

    pub(crate) fn daily_pause_blocks(&self, pause: &DailyPause, limits: DailyBudget, day: NaiveDate) -> bool {
        if pause.day != day || (limits.calls == 0 && limits.tokens == 0 && limits.cost_micros == 0) {
            return false;
        }
        // Older checkpoints recorded only a total, not the input/output split.
        let Some(input) = pause.input_tokens else { return pause.blocks(day, limits) };
        if limits.validate().is_err() { return true; }
        // The pricing snapshot may acquire the store lock. Read it first, and
        // never assume a missing override/multiplier means the default price.
        let prices = if limits.cost_micros > 0 && limits.rates().is_none() {
            let Ok(prices) = crate::provider_catalog::pricing_snapshot() else { return true };
            Some(prices)
        } else { None };
        self.with_read_connection(|conn| {
            let Some((provider, model, output)) = crate::llm::memory_review_budget_target(conn) else { return Ok(true) };
            let usage = usage_on(conn, day, limits)?;
            let rates = limits.rates().or_else(|| catalog_rates(conn, prices.as_deref()?, &provider, &model));
            Ok(check_admission(&usage, limits, rates, input, output).is_err())
        }).unwrap_or(true)
    }

    pub(crate) fn reserve_dream_attempt(&self, run_id: &str, provider: &str, model: &str,
        input: u64, output: u64, providers: &[ProviderConfig]) -> Result<Admission, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        dream_health::ensure_effects(&tx)?;
        let day = Local::now().date_naive();
        let raw: Option<String> = tx.query_row("SELECT value_json FROM app_settings WHERE setting_key=?1",
            [DREAMING_CONFIG_KEY], |row| row.get(0)).optional().map_err(|e| e.to_string())?;
        let config = raw.map(|text| serde_json::from_str::<DreamingConfig>(&text)).transpose()
            .map_err(|_| "无法读取梦境预算，未发送请求".to_string())?.unwrap_or_default();
        let limits = config.daily_budget;
        limits.validate()?;
        let usage = usage_on(&tx, day, limits)?;
        let rates = limits.rates().or_else(|| catalog_rates(&tx, providers, provider, model));
        let (required_tokens, required_micros) = match check_admission(&usage, limits, rates, input, output) {
            Ok(estimate) => estimate,
            Err(pause) => return Ok(Admission::Paused(pause)),
        };
        if usage.calls == 0 {
            tx.execute("DELETE FROM memory_dream_attempts WHERE day<?1", [(day - chrono::Duration::days(35)).to_string()])
                .map_err(|e| e.to_string())?;
        }
        tx.execute("INSERT INTO memory_dream_attempts(day,input_tokens,output_tokens,cost_micros) VALUES (?1,?2,?3,?4)",
            params![day.to_string(), input, output, required_micros]).map_err(|e| e.to_string())?;
        let attempt_id = tx.last_insert_rowid();
        let changed = tx.execute("UPDATE memory_dream_runs SET llm_calls=llm_calls+1 WHERE id=?1 AND status='running'", [run_id])
            .map_err(|e| e.to_string())?;
        if changed != 1 { return Err("本轮梦境已停止，未发送请求".into()); }
        tx.execute("INSERT INTO memory_dream_effects(dream_id,calls,tokens,cost_micros,unpriced,estimated)
            VALUES(?1,1,?2,?3,?4,1) ON CONFLICT(dream_id) DO UPDATE SET calls=calls+1,
            tokens=tokens+excluded.tokens,cost_micros=cost_micros+excluded.cost_micros,
            unpriced=unpriced+excluded.unpriced,estimated=estimated+1",
            params![run_id, required_tokens, required_micros.unwrap_or(0), required_micros.is_none()])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(Admission::Granted(Reservation { store: self.clone(), attempt_id, run_id: run_id.into(), rates,
            input, output, held_micros: required_micros }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory_dreaming::new_dream_record;
    use crate::telemetry_store::schema;

    fn configure(store: &TelemetryStore, limits: DailyBudget) {
        store.app_setting_set(DREAMING_CONFIG_KEY, &DreamingConfig {
            daily_budget: limits, ..Default::default()
        }).unwrap();
    }

    fn setup(store: &TelemetryStore, limits: DailyBudget) {
        configure(store, limits);
        store.dream_job_start(&new_dream_record("run".into(), "safe_auto".into())).unwrap();
    }

    fn reserve(store: &TelemetryStore, input: u64, output: u64) -> Admission {
        store.reserve_dream_attempt("run", "fixture", "fixture-model", input, output, &[]).unwrap()
    }

    fn select_review_model(store: &TelemetryStore, id: &str, model: &str, output: Option<u32>) {
        store.app_setting_set("memory_extraction_config", &crate::llm::MemoryExtractionConfig {
            provider_id: Some(id.to_string()),
        }).unwrap();
        let document = serde_json::json!({
            "id": id, "name": id, "base_url": "https://fixture.invalid", "model": model,
            "api_key": "", "is_custom": true, "enabled": true, "max_output_tokens": output,
        });
        let conn = store.conn.lock().unwrap();
        conn.execute("INSERT INTO model_provider_connections(id,namespace,legacy_id,document_json,protocol)
            VALUES(?1,?2,?1,?3,'openai_chat') ON CONFLICT(id) DO UPDATE SET document_json=excluded.document_json",
            params![id, crate::model_registry::LLM, document.to_string()]).unwrap();
        // Credential presence is sufficient. No real secret or vault is needed.
        conn.execute("INSERT OR IGNORE INTO model_secret_values(id,key_id,envelope) VALUES(?1,'fixture',X'00')", [id]).unwrap();
        conn.execute("INSERT OR IGNORE INTO model_provider_credentials(id,provider_id,secret_ref) VALUES(?1,?1,?1)", [id]).unwrap();
    }

    #[test]
    fn daily_budget_defaults_are_uncapped_and_saved_limits_are_preserved() {
        let store = TelemetryStore::in_memory();
        let defaults = store.dream_config().unwrap().daily_budget;
        assert_eq!((defaults.calls, defaults.tokens, defaults.cost_micros), (0, 0, 0));
        let partial: DailyBudget = serde_json::from_str(r#"{"calls":5}"#).unwrap();
        assert_eq!((partial.calls, partial.tokens, partial.cost_micros), (5, 0, 0));
        let saved = DailyBudget { calls: 100, tokens: 1_000_000, ..defaults };
        setup(&store, saved);
        assert_eq!(store.dream_config().unwrap().daily_budget, saved);
        let Admission::Paused(pause) = reserve(&store, 1_000_000, 1) else { panic!("saved limit ignored") };
        configure(&store, defaults);
        assert!(!store.daily_pause_blocks(&pause, defaults, pause.day));
        assert!(matches!(reserve(&store, 1_000_000, 1), Admission::Granted(_)));
        let usage = store.dream_daily_usage(defaults).unwrap();
        assert_eq!((usage.calls, usage.tokens), (1, 1_000_001));
    }

    #[test]
    fn daily_budget_v15_upgrade_preserves_legacy_config_and_open_job() {
        let conn = schema::initialize_database(Connection::open_in_memory().unwrap()).unwrap();
        conn.execute_batch(r#"
            DROP TABLE memory_dream_attempts;
            PRAGMA user_version=15;
            INSERT INTO app_settings(setting_key,value_json,updated_at)
                VALUES('memory_dreaming_config','{"mode":"review_only","enabled":true}','now');
            INSERT INTO memory_dream_runs(id,started_at,mode,status,summary_json)
                VALUES('run','now','review_only','paused_user','{}');
            INSERT INTO memory_dream_jobs(dream_id) VALUES('run');
        "#).unwrap();
        let store = TelemetryStore::from_connection(schema::initialize_database(conn).unwrap());
        let config = crate::memory_dreaming::read_config(&store);
        assert_eq!(config.mode, "review_only");
        assert_eq!(config.daily_budget, DailyBudget::default());
        assert_eq!(store.dream_job_pending().unwrap().unwrap().status, "paused_user");
        assert_eq!(store.dream_daily_usage(config.daily_budget).unwrap().calls, 0);
    }

    #[test]
    fn daily_budget_reservation_survives_reopen_and_history_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("budget.db");
        let open = || TelemetryStore::from_connection(schema::initialize_database(Connection::open(&path).unwrap()).unwrap());
        let limits = DailyBudget { calls: 1, ..Default::default() };
        {
            let store = open();
            setup(&store, limits);
            assert!(matches!(reserve(&store, 20, 80), Admission::Granted(_)));
            assert!(store.dream_job_abandon("run", "now").unwrap());
            assert!(store.dream_run_delete("run").unwrap());
        }
        let store = open();
        setup(&store, limits);
        let Admission::Paused(pause) = reserve(&store, 1, 1) else { panic!("lost reservation") };
        assert_eq!(pause.reason, "calls");
        let today = store.dream_daily_usage(limits).unwrap();
        assert_eq!((today.calls, today.tokens, today.estimated_calls), (1, 100, 1));
        let tomorrow = today.day.succ_opt().unwrap();
        assert!(!pause.blocks(tomorrow, limits));
        assert_eq!(usage_on(&store.conn.lock().unwrap(), tomorrow, limits).unwrap().calls, 0);
    }

    #[test]
    fn dream_attempt_repairs_missing_effects_before_the_first_report() {
        let store = TelemetryStore::in_memory();
        let limits = DailyBudget { calls: 1, ..Default::default() };
        setup(&store, limits);
        store.conn.lock().unwrap().execute_batch("DROP TABLE memory_dream_effects").unwrap();
        let Admission::Granted(held) = reserve(&store, 20, 30) else { panic!("first attempt blocked") };
        let usage = store.dream_health(Some("run")).unwrap().run.unwrap();
        assert_eq!((usage.calls, usage.tokens), (1, Some(50)));
        assert!(matches!(reserve(&store, 1, 1), Admission::Paused(_)));
        held.release().unwrap();
        assert_eq!(store.dream_daily_usage(limits).unwrap().calls, 0);
    }

    #[test]
    fn daily_budget_reconciles_real_usage_and_does_not_double_count_subsets() {
        let store = TelemetryStore::in_memory();
        let limits = DailyBudget { tokens: 100, input_micros: 1_000_000, output_micros: 2_000_000,
            cost_micros: 160, ..Default::default() };
        setup(&store, limits);
        let Admission::Granted(held) = reserve(&store, 40, 60) else { panic!("exact limit should fit") };
        let Admission::Paused(pause) = reserve(&store, 1, 1) else { panic!("reservation ignored") };
        assert_eq!(pause.reason, "tokens");
        held.settle(&TokenUsage { input_tokens: Some(10), output_tokens: Some(20), total_tokens: Some(30),
            cached_input_tokens: Some(8), reasoning_output_tokens: Some(12) }).unwrap();
        let usage = store.dream_daily_usage(limits).unwrap();
        assert_eq!((usage.calls, usage.tokens, usage.cost_micros, usage.estimated_calls), (1, 30, 50, 0));
        let Admission::Paused(pause) = reserve(&store, 1, 55) else { panic!("cost limit ignored") };
        assert_eq!(pause.reason, "cost");
        assert_eq!(pause.required_micros, Some(111));
        let Admission::Granted(held) = reserve(&store, 10, 50) else { panic!("remaining budget should fit") };
        held.release().unwrap();
        assert_eq!(store.dream_daily_usage(limits).unwrap().calls, 1);
        assert_eq!(store.dream_run_get("run").unwrap().unwrap().llm_calls, 1);
        let report = store.dream_health(Some("run")).unwrap().run.unwrap();
        assert_eq!((report.calls, report.tokens, report.cost_micros, report.estimated_calls), (1, Some(30), Some(50), 0));
    }

    #[test]
    fn daily_budget_unknown_price_is_not_free_and_limits_can_be_revised() {
        let store = TelemetryStore::in_memory();
        let limits = DailyBudget::default();
        setup(&store, limits);
        let Admission::Granted(held) = reserve(&store, 30, 40) else { panic!("uncapped amount") };
        held.settle(&TokenUsage::default()).unwrap();
        let usage = store.dream_daily_usage(limits).unwrap();
        assert_eq!((usage.tokens, usage.estimated_calls, usage.unpriced_calls), (70, 1, 1));
        let report = store.dream_health(Some("run")).unwrap().run.unwrap();
        assert_eq!((report.tokens, report.cost_micros, report.estimated_calls), (Some(70), None, 1));
        let capped = DailyBudget { cost_micros: 100, ..limits };
        configure(&store, capped);
        let Admission::Paused(pause) = reserve(&store, 1, 1) else { panic!("unknown price sent") };
        assert_eq!(pause.reason, "price");
        let priced = DailyBudget { input_micros: 1_000_000, output_micros: 1_000_000, ..capped };
        assert!(!pause.blocks(usage.day, priced));
        configure(&store, priced);
        assert_eq!(store.dream_daily_usage(priced).unwrap().cost_micros, 70);
        assert!(matches!(reserve(&store, 10, 20), Admission::Granted(_)));
        assert_eq!(store.dream_daily_usage(priced).unwrap().cost_micros, 100);
    }

    #[test]
    fn daily_budget_uses_only_direct_or_unambiguous_provider_owned_prices() {
        let store = TelemetryStore::in_memory();
        let limits = DailyBudget { cost_micros: 1000, ..Default::default() };
        setup(&store, limits);
        {
            let conn = store.conn.lock().unwrap();
            conn.execute_batch(r#"
                INSERT INTO model_catalog(provider_id,model_id,aliases,input_per_mtok,output_per_mtok,source,updated_at) VALUES
                    ('other','shared','["shared","only-other"]',1,1,'models_dev','now'),
                    ('third','shared','["shared"]',2,2,'models_dev','now'),
                    ('openai','gpt-guessed','[]',1,1,'models_dev','now'),
                    ('fixture','first','["promo","duplicate","direct"]',2,4,'models_dev','now'),
                    ('fixture','second','["DUPLICATE"]',NULL,NULL,'models_dev','now'),
                    ('fixture','direct','[]',3,5,'models_dev','now');
            "#).unwrap();
            let prices: Vec<ProviderConfig> = serde_json::from_value(serde_json::json!([{
                "id": "fixture", "name": "fixture", "cost_multiplier": 2.0,
                "model_overrides": {"first": {"input_per_mtok": 5, "output_per_mtok": 6}}
            }])).unwrap();
            let direct = catalog_rates(&conn, &prices, "fixture", "direct").unwrap();
            assert_eq!(direct.charge(1, 1, 0), 16);
            let alias = catalog_rates(&conn, &prices, "fixture", "PROMO").unwrap();
            assert_eq!(alias.charge(1, 1, 0), 22);
        }
        for model in ["shared", "only-other", "gpt-guessed", "duplicate"] {
            let admission = store.reserve_dream_attempt("run", "fixture", model, 10, 20, &[]).unwrap();
            let Admission::Paused(pause) = admission else { panic!("guessed price for {model}") };
            assert_eq!(pause.reason, "price");
            assert_eq!(pause.required_micros, None);
        }
        assert_eq!(store.dream_daily_usage(limits).unwrap().calls, 0);
    }

    #[test]
    fn daily_pause_rechecks_catalog_provider_and_model_without_reserving() {
        let store = TelemetryStore::in_memory();
        let limits = DailyBudget { cost_micros: 100, ..Default::default() };
        setup(&store, limits);
        select_review_model(&store, "fixture", "fixture-model", Some(30));
        let Admission::Paused(pause) = reserve(&store, 10, 30) else { panic!("missing price") };
        assert_eq!(pause.reason, "price");
        assert_eq!(pause.input_tokens, Some(10));
        let blocked = || store.daily_pause_blocks(&pause, limits, pause.day);
        assert!(blocked());
        store.conn.lock().unwrap().execute_batch("
            INSERT INTO model_catalog(provider_id,model_id,input_per_mtok,output_per_mtok,source,updated_at) VALUES
                ('fixture','fixture-model',2,3,'user_override','now'),
                ('other','fixture-model',1,2,'user_override','now');
        ").unwrap();
        assert!(blocked(), "the selected pair costs 110, not 70");
        select_review_model(&store, "other", "fixture-model", Some(30));
        assert!(!blocked());
        select_review_model(&store, "other", "unknown", Some(30));
        assert!(blocked());
        select_review_model(&store, "fixture", "fixture-model", Some(30));
        store.conn.lock().unwrap().execute("UPDATE model_catalog SET input_per_mtok=1 WHERE provider_id='fixture'", []).unwrap();
        assert!(!blocked(), "the corrected catalog price fits exactly");
        assert_eq!(store.dream_daily_usage(limits).unwrap().calls, 0);
        assert_eq!(store.dream_run_get("run").unwrap().unwrap().llm_calls, 0);
    }

    #[test]
    fn daily_pause_rechecks_output_allowance_and_live_holds() {
        let store = TelemetryStore::in_memory();
        let limits = DailyBudget { tokens: 100, ..Default::default() };
        setup(&store, limits);
        select_review_model(&store, "fixture", "fixture-model", Some(70));
        let Admission::Granted(hold) = reserve(&store, 10, 10) else { panic!("first call should fit") };
        let Admission::Paused(pause) = reserve(&store, 20, 70) else { panic!("token cap ignored") };
        let blocked = || store.daily_pause_blocks(&pause, limits, pause.day);
        assert!(blocked());
        assert!(store.daily_pause_blocks(&pause, DailyBudget { tokens: 109, ..limits }, pause.day));
        assert!(!store.daily_pause_blocks(&pause, limits, pause.day.succ_opt().unwrap()));
        select_review_model(&store, "fixture", "fixture-model", Some(60));
        assert!(!blocked(), "the reduced output limit now fits exactly");
        select_review_model(&store, "fixture", "fixture-model", Some(70));
        assert!(blocked());
        hold.release().unwrap();
        assert!(!blocked());
        assert_eq!(store.dream_daily_usage(limits).unwrap().calls, 0);
    }

    #[test]
    fn daily_budget_catalog_prices_cached_tokens_separately() {
        let store = TelemetryStore::in_memory();
        let limits = DailyBudget { cost_micros: 1000, ..Default::default() };
        setup(&store, limits);
        {
            let conn = store.conn.lock().unwrap();
            crate::provider_catalog::ensure_catalog_table(&conn).unwrap();
            conn.execute("INSERT INTO model_catalog(provider_id,model_id,input_per_mtok,output_per_mtok,cache_read_per_mtok,source,updated_at)
                VALUES ('fixture','fixture-model',2,4,0.5,'user_override','now')", []).unwrap();
        }
        let Admission::Granted(held) = reserve(&store, 100, 100) else { panic!("missing catalog price") };
        held.settle(&TokenUsage { input_tokens: Some(20), output_tokens: Some(10), cached_input_tokens: Some(10),
            ..Default::default() }).unwrap();
        assert_eq!(store.dream_daily_usage(limits).unwrap().cost_micros, 65);
    }

    #[test]
    fn daily_budget_cannot_be_spent_twice_by_concurrent_reservations() {
        let store = TelemetryStore::in_memory();
        setup(&store, DailyBudget { calls: 1, ..Default::default() });
        let handles: Vec<_> = (0..2).map(|_| {
            let store = store.clone();
            std::thread::spawn(move || matches!(reserve(&store, 10, 10), Admission::Granted(_)))
        }).collect();
        assert_eq!(handles.into_iter().map(|handle| handle.join().unwrap()).filter(|granted| *granted).count(), 1);
    }
}
