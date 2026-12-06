//! User-entered rates for the Token usage estimator, not provider billing prices.
use super::{TelemetryStore, Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const SETTING: &str = "usage_pricing.rules_v1";

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub(crate) struct UsagePricingRule {
    input: f64,
    output: f64,
    cache: f64,
}

type PricingRules = BTreeMap<String, UsagePricingRule>;

#[derive(Deserialize, Serialize)]
struct VersionedRule {
    // Zero identifies a migrated rule with no trustworthy edit time.
    updated_at_ms: i64,
    rates: UsagePricingRule,
}

type VersionedRules = BTreeMap<String, VersionedRule>;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UsagePriceField {
    Input,
    Output,
    Cache,
}

impl UsagePricingRule {
    fn is_valid(self) -> bool {
        [self.input, self.output, self.cache].into_iter().all(valid_rate)
    }
}

fn valid_rate(rate: f64) -> bool {
    rate.is_finite() && rate >= 0.0
}

fn valid_key(key: &str) -> bool {
    key.split_once('\0').is_some_and(|(source, model)| !source.trim().is_empty() && !model.contains('\0'))
}

fn read_rules(conn: &Connection) -> Result<VersionedRules, String> {
    let json: Option<String> = conn.query_row(
        "SELECT value_json FROM app_settings WHERE setting_key = ?1", [SETTING], |row| row.get(0),
    ).optional().map_err(|e| e.to_string())?;
    json.map_or_else(|| Ok(BTreeMap::new()), |json| serde_json::from_str(&json).map_err(|e| e.to_string()))
}

fn write_rules(conn: &Connection, rules: &VersionedRules) -> Result<(), String> {
    let json = serde_json::to_string(rules).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO app_settings (setting_key, value_json, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
        params![SETTING, json, chrono::Utc::now().to_rfc3339()],
    ).map_err(|e| e.to_string())?;
    Ok(())
}

fn visible_rules(rules: VersionedRules) -> PricingRules {
    rules.into_iter().map(|(key, rule)| (key, rule.rates)).collect()
}

impl TelemetryStore {
    fn change_usage_pricing<T>(
        &self, change: impl FnOnce(&mut VersionedRules) -> (T, bool),
    ) -> Result<T, String> {
        let mut conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        let mut rules = read_rules(&tx)?;
        let (out, changed) = change(&mut rules);
        if changed { write_rules(&tx, &rules)?; }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(out)
    }

    pub(crate) fn usage_pricing_payload(&self) -> Result<Option<Vec<u8>>, String> {
        let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
        let rules = read_rules(&conn)?;
        if rules.is_empty() { return Ok(None); }
        serde_json::to_vec(&rules).map(Some).map_err(|e| e.to_string())
    }

    pub(crate) fn merge_usage_pricing(&self, plain: &str) -> Result<bool, String> {
        let incoming: VersionedRules = serde_json::from_str(plain).map_err(|e| e.to_string())?;
        if incoming.iter().any(|(key, rule)| !valid_key(key) || rule.updated_at_ms < 0 || !rule.rates.is_valid()) {
            return Err("Invalid usage pricing rules".into());
        }
        self.change_usage_pricing(|rules| {
            let mut changed = false;
            for (key, other) in incoming {
                // Merge per source/model. A deterministic tie-break keeps peers
                // convergent even for legacy migrations or same-ms edits.
                let newer = rules.get(&key).is_none_or(|local| {
                    other.updated_at_ms.cmp(&local.updated_at_ms)
                        .then_with(|| other.rates.input.total_cmp(&local.rates.input))
                        .then_with(|| other.rates.output.total_cmp(&local.rates.output))
                        .then_with(|| other.rates.cache.total_cmp(&local.rates.cache)).is_gt()
                });
                if newer { rules.insert(key, other); changed = true; }
            }
            (changed, changed)
        })
    }

    fn load_usage_pricing(&self, legacy: Option<PricingRules>) -> Result<PricingRules, String> {
        let Some(legacy) = legacy.filter(|rules| !rules.is_empty()) else {
            let conn = self.conn.lock().map_err(|_| "telemetry store lock poisoned".to_string())?;
            return read_rules(&conn).map(visible_rules);
        };
        self.change_usage_pricing(|rules| {
            let mut changed = false;
            for (key, rates) in legacy {
                if !valid_key(&key) || !rates.is_valid() || rates == UsagePricingRule::default() { continue; }
                if let std::collections::btree_map::Entry::Vacant(entry) = rules.entry(key) {
                    entry.insert(VersionedRule { updated_at_ms: 0, rates });
                    changed = true;
                }
            }
            (rules.iter().map(|(key, rule)| (key.clone(), rule.rates)).collect(), changed)
        })
    }

    fn set_usage_price(&self, key: String, field: UsagePriceField, rate: f64) -> Result<UsagePricingRule, String> {
        if !valid_key(&key) || !valid_rate(rate) { return Err("Invalid usage price".into()); }
        self.change_usage_pricing(|rules| {
            let previous = rules.get(&key);
            let mut rates = previous.map_or_else(UsagePricingRule::default, |rule| rule.rates);
            let target = match field {
                UsagePriceField::Input => &mut rates.input,
                UsagePriceField::Output => &mut rates.output,
                UsagePriceField::Cache => &mut rates.cache,
            };
            if *target == rate { return (rates, false); }
            *target = rate;
            let now = chrono::Utc::now().timestamp_millis();
            let updated_at_ms = previous.map_or(now, |rule| now.max(rule.updated_at_ms.saturating_add(1)));
            // All-zero rules remain versioned so clearing a price also syncs.
            rules.insert(key, VersionedRule { updated_at_ms, rates });
            (rates, true)
        })
    }
}

#[tauri::command]
pub(crate) async fn telemetry_usage_pricing_get(
    store: tauri::State<'_, TelemetryStore>, legacy: Option<PricingRules>,
) -> Result<PricingRules, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.load_usage_pricing(legacy)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn telemetry_usage_pricing_set(
    store: tauri::State<'_, TelemetryStore>, key: String, field: UsagePriceField, rate: f64,
) -> Result<UsagePricingRule, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.set_usage_price(key, field, rate)).await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrated_prices_merge_without_overwriting_edits_or_resurrecting_cleared_rules() {
        let a = TelemetryStore::in_memory();
        let b = TelemetryStore::in_memory();
        let left = "codex\0model-a".to_string();
        let right = "claude\0model-b".to_string();
        let legacy = |key: &str| Some(BTreeMap::from([(key.to_string(), UsagePricingRule { output: 3.0, ..Default::default() })]));
        a.load_usage_pricing(legacy(&left)).unwrap();
        b.load_usage_pricing(legacy(&right)).unwrap();
        let send = |src: &TelemetryStore, dst: &TelemetryStore| {
            let plain = String::from_utf8(src.usage_pricing_payload().unwrap().unwrap()).unwrap();
            dst.merge_usage_pricing(&plain).unwrap()
        };
        assert!(send(&a, &b));
        assert!(send(&b, &a));
        assert_eq!(a.load_usage_pricing(None).unwrap().len(), 2);
        a.set_usage_price(left.clone(), UsagePriceField::Output, 0.0).unwrap();
        assert!(send(&a, &b));
        assert_eq!(b.load_usage_pricing(legacy(&left)).unwrap()[&left].output, 0.0);
        assert!(!send(&b, &a));
        assert_eq!(a.usage_pricing_payload().unwrap(), b.usage_pricing_payload().unwrap());
    }
}
