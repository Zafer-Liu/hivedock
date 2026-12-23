//! Durable storage and whole-year corpus queries for Annual Letters (年度来信).

use super::*;
use chrono::{Datelike, Timelike};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn table_present(conn: &Connection) -> Result<bool, String> {
    let count: i64 = conn
        .prepare_cached(
            "SELECT COUNT(*) FROM main.sqlite_schema
             WHERE type = 'table'
               AND name IN ('annual_letters', 'annual_letter_monthly_summaries')",
        )
        .and_then(|mut stmt| stmt.query_row([], |row| row.get(0)))
        .map_err(|error| error.to_string())?;
    Ok(count == 2)
}

pub(super) fn initialize(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS annual_letters (
            id TEXT PRIMARY KEY,
            year INTEGER NOT NULL,
            title TEXT NOT NULL,
            content TEXT NOT NULL,
            prompt TEXT NOT NULL,
            provider_id TEXT NOT NULL,
            provider_name TEXT NOT NULL,
            model_name TEXT NOT NULL,
            mode TEXT NOT NULL DEFAULT 'monthly_to_annual',
            stage_count INTEGER NOT NULL DEFAULT 1,
            memory_count INTEGER NOT NULL DEFAULT 0,
            l2_snapshot_count INTEGER NOT NULL DEFAULT 0,
            has_l3_profile INTEGER NOT NULL DEFAULT 0,
            active_months_json TEXT NOT NULL DEFAULT '[]',
            evidence_summary_json TEXT NOT NULL DEFAULT '{}',
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_annual_letters_year_created
            ON annual_letters(year DESC, created_at DESC);
        CREATE TABLE IF NOT EXISTS annual_letter_monthly_summaries (
            year INTEGER NOT NULL,
            month INTEGER NOT NULL,
            provider_id TEXT NOT NULL,
            model_name TEXT NOT NULL,
            language TEXT NOT NULL,
            content_hash TEXT NOT NULL,
            summary TEXT NOT NULL,
            memory_count INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            PRIMARY KEY (year, month, provider_id, model_name, language)
        );",
    )
    .map_err(|error| error.to_string())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AnnualLetterEvidenceSummary {
    pub total_year_l1: i64,
    pub sampled_l1: u32,
    pub custom_l1: u32,
    pub l2_snapshots: u32,
    pub has_l3_profile: bool,
    pub session_count: i64,
    #[serde(default)]
    pub active_days_count: u32,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default)]
    pub top_domains: Vec<String>,
    pub period_digests: u32,
    pub served_model: Option<String>,
    pub elapsed_ms: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AnnualLetterRecord {
    pub id: String,
    pub year: i32,
    pub title: String,
    pub content: String,
    pub prompt: String,
    pub provider_id: String,
    pub provider_name: String,
    pub model_name: String,
    pub mode: String,
    pub stage_count: u32,
    pub memory_count: u32,
    pub l2_snapshot_count: u32,
    pub has_l3_profile: bool,
    pub active_months: Vec<u32>,
    pub evidence_summary: AnnualLetterEvidenceSummary,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AnnualLetterSummary {
    pub id: String,
    pub year: i32,
    pub title: String,
    pub model_name: String,
    pub provider_name: String,
    pub created_at: String,
    pub memory_count: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AnnualLetterMonthCount {
    pub month: u32,
    pub count: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AnnualLetterNamedCount {
    pub name: String,
    pub count: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AnnualLetterYearOption {
    pub year: i32,
    pub l1_count: i64,
    pub custom_count: i64,
    pub l2_snapshot_count: i64,
    pub session_count: i64,
    pub active_days_count: i64,
    pub active_months: Vec<u32>,
    pub letter_count: i64,
}

#[derive(Clone, Debug)]
pub struct AnnualLetterMemoryCandidate {
    pub id: String,
    pub memory: String,
    pub memory_type: String,
    pub durability: String,
    pub source: String,
    pub session_id: String,
    pub user_defined: bool,
    pub timestamp: String,
    pub year: i32,
    pub month: u32,
    pub importance_score: i64,
    pub pinned: bool,
    pub recall_count: i64,
    pub supporting_sessions: i64,
    pub supporting_agents: i64,
    pub domains: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct AnnualLetterAgentSpan {
    pub source: String,
    pub first_date: String,
    pub last_date: String,
    pub session_count: i64,
}

#[derive(Clone, Debug)]
pub struct AnnualLetterWorkspaceSpan {
    pub name: String,
    pub first_month: u32,
    pub last_month: u32,
    pub session_count: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct AnnualLetterDialogueMoment {
    pub date: String,
    pub time: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AnnualLetterDialogueRhythm {
    pub usage_active_days: i64,
    pub earliest_dialogue: Option<AnnualLetterDialogueMoment>,
    pub latest_dialogue: Option<AnnualLetterDialogueMoment>,
    pub peak_hour: Option<u8>,
    pub total_tokens: i64,
    pub source_table: String,
}

pub struct AnnualLetterCorpus {
    pub year: i32,
    pub year_l1: Vec<AnnualLetterMemoryCandidate>,
    pub custom_memories: Vec<AnnualLetterMemoryCandidate>,
    pub l2_snapshots: Vec<MemoryLayerDocument>,
    pub l3_profile: Option<MemoryLayerDocument>,
    pub month_counts: Vec<AnnualLetterMonthCount>,
    pub active_months: Vec<u32>,
    pub top_domains: Vec<AnnualLetterNamedCount>,
    pub all_domains: Vec<AnnualLetterNamedCount>,
    pub agents: Vec<String>,
    pub agent_spans: Vec<AnnualLetterAgentSpan>,
    pub workspace_spans: Vec<AnnualLetterWorkspaceSpan>,
    pub session_count: i64,
    pub active_days_count: i64,
    pub late_night_session_count: i64,
}

fn clean_workspace_name(raw_path: &str) -> Option<String> {
    let segment = raw_path
        .split(['/', '\\'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .next_back()?;
    if segment.chars().count() < 2 {
        return None;
    }
    let lower = segment.to_ascii_lowercase();
    const IGNORED: &[&str] = &[
        "users", "administrator", "desktop", "documents", "downloads", "home", "root", "tmp",
        "temp", "projects", "work", "workspace", "code", "src", "c:", "d:", "e:", "f:",
    ];
    if IGNORED.contains(&lower.as_str()) {
        return None;
    }
    Some(segment.to_string())
}

pub(crate) fn compute_dialogue_rhythm_from_minutes(
    year_prefix: &str,
    rows: &[(String, u8, u8, i64, i64)],
    total_tokens: i64,
    source_table: &str,
) -> AnnualLetterDialogueRhythm {
    let filtered: Vec<&(String, u8, u8, i64, i64)> = rows
        .iter()
        .filter(|(d, h, m, _, _)| d.starts_with(year_prefix) && *h < 24 && *m < 60)
        .collect();
    if filtered.is_empty() {
        return AnnualLetterDialogueRhythm {
            source_table: source_table.to_string(),
            ..Default::default()
        };
    }

    let mut days: BTreeSet<&str> = BTreeSet::new();
    let mut hour_counts = [0i64; 24];
    for (d, h, _, _, cnt) in &filtered {
        days.insert(d.as_str());
        hour_counts[*h as usize] += (*cnt).max(1);
    }
    let peak_hour = hour_counts
        .iter()
        .enumerate()
        .max_by_key(|(h, c)| (**c, std::cmp::Reverse(*h)))
        .filter(|(_, c)| **c > 0)
        .map(|(h, _)| h as u8);

    let mut earliest: Option<(u32, &str, u8, u8)> = None;
    let mut latest: Option<(u32, &str, u8, u8)> = None;
    let n = filtered.len();

    for gap_secs in [4 * 3600i64, 2 * 3600i64] {
        for i in 0..n {
            let (d, h, m, ep, _) = filtered[i];
            let mins = (*h as u32) * 60 + (*m as u32);
            let prev_gap = if i > 0 {
                ep.saturating_sub(filtered[i - 1].3)
            } else {
                i64::MAX
            };
            let next_gap = if i + 1 < n {
                filtered[i + 1].3.saturating_sub(*ep)
            } else {
                i64::MAX
            };

            if prev_gap >= gap_secs && (5 * 60..11 * 60).contains(&mins) {
                if earliest.is_none_or(|cur| mins < cur.0) {
                    earliest = Some((mins, d.as_str(), *h, *m));
                }
            }
            if next_gap >= gap_secs && (mins >= 22 * 60 || mins < 5 * 60) {
                let rank = if mins < 5 * 60 { mins + 24 * 60 } else { mins };
                if latest.is_none_or(|cur| rank > cur.0) {
                    latest = Some((rank, d.as_str(), *h, *m));
                }
            }
        }
        if earliest.is_some() && latest.is_some() {
            break;
        }
    }

    if earliest.is_none() {
        for i in 0..n {
            let (d, h, m, ep, _) = filtered[i];
            let mins = (*h as u32) * 60 + (*m as u32);
            let prev_gap = if i > 0 {
                ep.saturating_sub(filtered[i - 1].3)
            } else {
                i64::MAX
            };
            if prev_gap >= 4 * 3600 && (5 * 60..18 * 60).contains(&mins) {
                if earliest.is_none_or(|cur| mins < cur.0) {
                    earliest = Some((mins, d.as_str(), *h, *m));
                }
            }
        }
    }
    if earliest.is_none() {
        for (d, h, m, _, _) in &filtered {
            let mins = (*h as u32) * 60 + (*m as u32);
            if (5 * 60..12 * 60).contains(&mins) && earliest.is_none_or(|cur| mins < cur.0) {
                earliest = Some((mins, d.as_str(), *h, *m));
            }
        }
    }
    if latest.is_none() {
        for (d, h, m, _, _) in &filtered {
            let mins = (*h as u32) * 60 + (*m as u32);
            if mins >= 21 * 60 || mins < 5 * 60 {
                let rank = if mins < 5 * 60 { mins + 24 * 60 } else { mins };
                if latest.is_none_or(|cur| rank > cur.0) {
                    latest = Some((rank, d.as_str(), *h, *m));
                }
            }
        }
    }
    if latest.is_none() {
        for (d, h, m, _, _) in &filtered {
            let mins = (*h as u32) * 60 + (*m as u32);
            if (18 * 60..24 * 60).contains(&mins) && latest.is_none_or(|cur| mins > cur.0) {
                latest = Some((mins, d.as_str(), *h, *m));
            }
        }
    }

    AnnualLetterDialogueRhythm {
        usage_active_days: days.len() as i64,
        earliest_dialogue: earliest.map(|(_, d, h, m)| AnnualLetterDialogueMoment {
            date: d.to_string(),
            time: format!("{h:02}:{m:02}"),
        }),
        latest_dialogue: latest.map(|(_, d, h, m)| AnnualLetterDialogueMoment {
            date: d.to_string(),
            time: format!("{h:02}:{m:02}"),
        }),
        peak_hour,
        total_tokens,
        source_table: source_table.to_string(),
    }
}

pub(crate) fn parse_local_ymd(raw: &str) -> Option<(i32, u32, u32)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        let local = dt.with_timezone(&chrono::Local);
        return Some((local.year(), local.month(), local.day()));
    }
    if trimmed.len() >= 10 {
        let bytes = trimmed.as_bytes();
        if bytes[4] == b'-' && bytes[7] == b'-' {
            let year = trimmed[0..4].parse::<i32>().ok()?;
            let month = trimmed[5..7].parse::<u32>().ok()?;
            let day = trimmed[8..10].parse::<u32>().ok()?;
            if (1970..=2100).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day) {
                return Some((year, month, day));
            }
        }
    }
    None
}

pub(crate) fn parse_local_year_month(raw: &str) -> Option<(i32, u32)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        let local = dt.with_timezone(&chrono::Local);
        return Some((local.year(), local.month()));
    }
    if trimmed.len() >= 7 {
        let bytes = trimmed.as_bytes();
        if bytes[4] == b'-' {
            let year = trimmed[0..4].parse::<i32>().ok()?;
            let month = trimmed[5..7].parse::<u32>().ok()?;
            if (1970..=2100).contains(&year) && (1..=12).contains(&month) {
                return Some((year, month));
            }
        }
    }
    None
}

pub(crate) fn parse_local_hour(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&chrono::Local).hour());
    }
    if trimmed.len() >= 13 {
        let sep = trimmed.as_bytes()[10];
        if sep == b'T' || sep == b' ' {
            let hour = trimmed[11..13].parse::<u32>().ok()?;
            if hour < 24 {
                return Some(hour);
            }
        }
    }
    None
}

fn read_letter_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AnnualLetterRecord> {
    let active_months_json: String = row.get(13)?;
    let evidence_summary_json: String = row.get(14)?;
    let active_months = serde_json::from_str::<Vec<u32>>(&active_months_json).unwrap_or_default();
    let evidence_summary =
        serde_json::from_str::<AnnualLetterEvidenceSummary>(&evidence_summary_json)
            .unwrap_or_default();
    Ok(AnnualLetterRecord {
        id: row.get(0)?,
        year: row.get(1)?,
        title: row.get(2)?,
        content: row.get(3)?,
        prompt: row.get(4)?,
        provider_id: row.get(5)?,
        provider_name: row.get(6)?,
        model_name: row.get(7)?,
        mode: row.get(8)?,
        stage_count: row.get::<_, i64>(9)?.max(1) as u32,
        memory_count: row.get::<_, i64>(10)?.max(0) as u32,
        l2_snapshot_count: row.get::<_, i64>(11)?.max(0) as u32,
        has_l3_profile: row.get::<_, i64>(12)? != 0,
        active_months,
        evidence_summary,
        created_at: row.get(15)?,
    })
}

fn doc_touches_year(doc: &MemoryLayerDocument, year: i32) -> bool {
    let start_match = doc
        .window_start
        .as_deref()
        .and_then(parse_local_year_month)
        .is_some_and(|(y, _)| y == year);
    let end_match = doc
        .window_end
        .as_deref()
        .and_then(parse_local_year_month)
        .is_some_and(|(y, _)| y == year);
    let created_match = parse_local_year_month(&doc.created_at).is_some_and(|(y, _)| y == year);
    start_match || end_match || created_match
}

impl TelemetryStore {
    pub fn annual_letter_available_years(
        &self,
        default_year: i32,
    ) -> Result<Vec<AnnualLetterYearOption>, String> {
        self.with_read_connection(|conn| {
            struct YearAcc {
                l1_count: i64,
                l2_snapshot_count: i64,
                sessions: HashSet<String>,
                months: BTreeSet<u32>,
                days: BTreeSet<(u32, u32)>,
                letter_count: i64,
            }
            impl YearAcc {
                fn new() -> Self {
                    Self {
                        l1_count: 0,
                        l2_snapshot_count: 0,
                        sessions: HashSet::new(),
                        months: BTreeSet::new(),
                        days: BTreeSet::new(),
                        letter_count: 0,
                    }
                }
            }
            let mut years: BTreeMap<i32, YearAcc> = BTreeMap::new();
            years.entry(default_year).or_insert_with(YearAcc::new);

            let mut total_custom_memories = 0i64;
            {
                let mut stmt = conn
                    .prepare(
                        "SELECT COALESCE(event_time, created_at), user_defined
                           FROM local_memory_items
                          WHERE id NOT LIKE 'plaza:%'",
                    )
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0))
                    })
                    .map_err(|error| error.to_string())?;
                for row in rows {
                    let (ts, user_defined) = row.map_err(|error| error.to_string())?;
                    if user_defined {
                        total_custom_memories += 1;
                    } else if let Some((year, month, day)) = parse_local_ymd(&ts) {
                        let acc = years.entry(year).or_insert_with(YearAcc::new);
                        acc.l1_count += 1;
                        acc.months.insert(month);
                        acc.days.insert((month, day));
                    } else if let Some((year, month)) = parse_local_year_month(&ts) {
                        let acc = years.entry(year).or_insert_with(YearAcc::new);
                        acc.l1_count += 1;
                        acc.months.insert(month);
                    }
                }
            }

            {
                let mut stmt = conn
                    .prepare(
                        "SELECT window_start, window_end, created_at
                           FROM memory_layer_documents
                          WHERE layer = 'l2' AND state IN ('published', 'archived')",
                    )
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    })
                    .map_err(|error| error.to_string())?;
                for row in rows {
                    let (start, end, created) = row.map_err(|error| error.to_string())?;
                    let mut touched = BTreeSet::new();
                    for candidate in [start.as_deref(), end.as_deref(), Some(created.as_str())]
                        .into_iter()
                        .flatten()
                    {
                        if let Some((y, _)) = parse_local_year_month(candidate) {
                            touched.insert(y);
                        }
                    }
                    for y in touched {
                        years.entry(y).or_insert_with(YearAcc::new).l2_snapshot_count += 1;
                    }
                }
            }

            {
                let mut stmt = conn
                    .prepare("SELECT occurred_at, source, session_id FROM agent_events WHERE occurred_at IS NOT NULL")
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    })
                    .map_err(|error| error.to_string())?;
                for row in rows {
                    let (occurred_at, source, session_id) = row.map_err(|error| error.to_string())?;
                    if let Some((year, month, day)) = parse_local_ymd(&occurred_at) {
                        let acc = years.entry(year).or_insert_with(YearAcc::new);
                        acc.sessions.insert(format!("{source}:{session_id}"));
                        acc.days.insert((month, day));
                    } else if let Some((year, _)) = parse_local_year_month(&occurred_at) {
                        years
                            .entry(year)
                            .or_insert_with(YearAcc::new)
                            .sessions
                            .insert(format!("{source}:{session_id}"));
                    }
                }
            }

            if table_present(conn)? {
                let mut stmt = conn
                    .prepare("SELECT year, COUNT(*) FROM annual_letters GROUP BY year")
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map([], |row| Ok((row.get::<_, i32>(0)?, row.get::<_, i64>(1)?)))
                    .map_err(|error| error.to_string())?;
                for row in rows {
                    let (year, count) = row.map_err(|error| error.to_string())?;
                    years.entry(year).or_insert_with(YearAcc::new).letter_count = count;
                }
            }

            let mut out: Vec<AnnualLetterYearOption> = years
                .into_iter()
                .map(|(year, acc)| AnnualLetterYearOption {
                    year,
                    l1_count: acc.l1_count,
                    custom_count: total_custom_memories,
                    l2_snapshot_count: acc.l2_snapshot_count,
                    session_count: acc.sessions.len() as i64,
                    active_days_count: acc.days.len() as i64,
                    active_months: acc.months.into_iter().collect(),
                    letter_count: acc.letter_count,
                })
                .collect();
            out.sort_by(|left, right| right.year.cmp(&left.year));
            Ok(out)
        })
    }

    pub fn annual_letter_corpus(&self, year: i32) -> Result<AnnualLetterCorpus, String> {
        self.with_read_connection(|conn| {
            let mut domain_map: HashMap<String, Vec<String>> = HashMap::new();
            {
                let mut stmt = conn
                    .prepare(
                        "SELECT md.memory_id, d.id, d.name
                           FROM local_memory_domains md
                           JOIN memory_domains d ON d.id = md.domain_id
                          WHERE d.id != 'square_acquisition'
                          ORDER BY md.weight DESC",
                    )
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    })
                    .map_err(|error| error.to_string())?;
                for row in rows {
                    let (memory_id, domain_id, name) = row.map_err(|error| error.to_string())?;
                    if domain_id == "unclassified" {
                        continue;
                    }
                    let entry = domain_map.entry(memory_id).or_default();
                    if !entry.contains(&name) {
                        entry.push(name);
                    }
                }
            }

            let mut year_l1 = Vec::new();
            let mut custom_memories = Vec::new();
            let mut month_buckets = [0i64; 12];
            let mut domain_counts: HashMap<String, i64> = HashMap::new();
            let mut agent_set: BTreeSet<String> = BTreeSet::new();
            let mut active_days: BTreeSet<(u32, u32)> = BTreeSet::new();

            {
                let mut stmt = conn
                    .prepare(
                        "SELECT m.id, m.memory, m.memory_type, m.durability, m.source, m.session_id,
                                m.user_defined, COALESCE(m.event_time, m.created_at),
                                COALESCE(imp.score, 0), COALESCE(imp.pinned, 0),
                                COALESCE(imp.recall_count, 0), COALESCE(imp.supporting_sessions, 0),
                                COALESCE(imp.supporting_agents, 0)
                           FROM local_memory_items m
                           LEFT JOIN memory_importance imp ON imp.memory_id = m.id
                          WHERE m.id NOT LIKE 'plaza:%'
                          ORDER BY COALESCE(m.event_time, m.created_at) ASC, m.id ASC",
                    )
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, String>(5)?,
                            row.get::<_, i64>(6)? != 0,
                            row.get::<_, String>(7)?,
                            row.get::<_, i64>(8)?,
                            row.get::<_, i64>(9)? != 0,
                            row.get::<_, i64>(10)?,
                            row.get::<_, i64>(11)?,
                            row.get::<_, i64>(12)?,
                        ))
                    })
                    .map_err(|error| error.to_string())?;
                for row in rows {
                    let (
                        id,
                        memory,
                        memory_type,
                        durability,
                        source,
                        session_id,
                        user_defined,
                        timestamp,
                        importance_score,
                        pinned,
                        recall_count,
                        supporting_sessions,
                        supporting_agents,
                    ) = row.map_err(|error| error.to_string())?;
                    let domains = domain_map.remove(&id).unwrap_or_default();
                    let (item_year, item_month) =
                        parse_local_year_month(&timestamp).unwrap_or((year, 1));
                    let candidate = AnnualLetterMemoryCandidate {
                        id,
                        memory,
                        memory_type,
                        durability,
                        source: source.clone(),
                        session_id,
                        user_defined,
                        timestamp,
                        year: item_year,
                        month: item_month,
                        importance_score,
                        pinned,
                        recall_count,
                        supporting_sessions,
                        supporting_agents,
                        domains: domains.clone(),
                    };
                    if user_defined {
                        custom_memories.push(candidate);
                    } else if item_year == year {
                        let month_idx = (item_month.clamp(1, 12) - 1) as usize;
                        month_buckets[month_idx] += 1;
                        if let Some((y, m, d)) = parse_local_ymd(&candidate.timestamp) {
                            if y == year {
                                active_days.insert((m, d));
                            }
                        }
                        for d in domains {
                            *domain_counts.entry(d).or_insert(0) += 1;
                        }
                        if !source.trim().is_empty()
                            && source != "user"
                            && source != "manual_import"
                        {
                            agent_set.insert(source);
                        }
                        year_l1.push(candidate);
                    }
                }
            }

            let l2_snapshots = {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, layer, scope, content, state, token_estimate, source_count,
                                window_start, window_end, created_at, published_at
                           FROM memory_layer_documents
                          WHERE layer = 'l2' AND state IN ('published', 'archived')
                          ORDER BY created_at ASC",
                    )
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok(MemoryLayerDocument {
                            id: row.get(0)?,
                            layer: row.get(1)?,
                            scope: row.get(2)?,
                            content: row.get(3)?,
                            state: row.get(4)?,
                            token_estimate: row.get(5)?,
                            source_count: row.get(6)?,
                            window_start: row.get(7)?,
                            window_end: row.get(8)?,
                            created_at: row.get(9)?,
                            published_at: row.get(10)?,
                        })
                    })
                    .map_err(|error| error.to_string())?;
                let mut docs = Vec::new();
                for row in rows {
                    let doc = row.map_err(|error| error.to_string())?;
                    if doc_touches_year(&doc, year) {
                        docs.push(doc);
                    }
                }
                docs
            };

            let l3_profile = conn
                .query_row(
                    "SELECT id, layer, scope, content, state, token_estimate, source_count,
                            window_start, window_end, created_at, published_at
                       FROM memory_layer_documents
                      WHERE layer = 'l3' AND state = 'published'
                      ORDER BY published_at DESC, created_at DESC
                      LIMIT 1",
                    [],
                    |row| {
                        Ok(MemoryLayerDocument {
                            id: row.get(0)?,
                            layer: row.get(1)?,
                            scope: row.get(2)?,
                            content: row.get(3)?,
                            state: row.get(4)?,
                            token_estimate: row.get(5)?,
                            source_count: row.get(6)?,
                            window_start: row.get(7)?,
                            window_end: row.get(8)?,
                            created_at: row.get(9)?,
                            published_at: row.get(10)?,
                        })
                    },
                )
                .optional()
                .map_err(|error| error.to_string())?;

            let range_start = format!("{}-12-30", year - 1);
            let range_end = format!("{}-01-02", year + 1);
            let mut year_sessions: HashSet<String> = HashSet::new();
            let mut late_night_sessions: HashSet<String> = HashSet::new();
            struct AgentAcc {
                first_date: String,
                last_date: String,
                sessions: HashSet<String>,
            }
            struct WorkspaceAcc {
                first_month: u32,
                last_month: u32,
                sessions: HashSet<String>,
            }
            let mut agent_acc: HashMap<String, AgentAcc> = HashMap::new();
            let mut workspace_acc: HashMap<String, WorkspaceAcc> = HashMap::new();
            {
                let mut stmt = conn
                    .prepare(
                        "SELECT source, session_id, occurred_at, project_path
                           FROM agent_events
                          WHERE occurred_at >= ?1 AND occurred_at <= ?2",
                    )
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map(params![range_start, range_end], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, Option<String>>(3)?,
                        ))
                    })
                    .map_err(|error| error.to_string())?;
                for row in rows {
                    let (source, session_id, occurred_at, project_path) =
                        row.map_err(|error| error.to_string())?;
                    let ymd = parse_local_ymd(&occurred_at);
                    if let Some((y, m, d)) = ymd {
                        if y == year {
                            active_days.insert((m, d));
                        }
                    }
                    if let Some((y, month)) = parse_local_year_month(&occurred_at) {
                        if y == year {
                            let key = format!("{source}:{session_id}");
                            year_sessions.insert(key.clone());
                            if !source.trim().is_empty()
                                && source != "user"
                                && source != "manual_import"
                            {
                                agent_set.insert(source.clone());
                                let date_str = match ymd {
                                    Some((dy, dm, dd)) => format!("{dy:04}-{dm:02}-{dd:02}"),
                                    None => occurred_at.get(0..10).unwrap_or("").to_string(),
                                };
                                let entry = agent_acc.entry(source).or_insert_with(|| AgentAcc {
                                    first_date: date_str.clone(),
                                    last_date: date_str.clone(),
                                    sessions: HashSet::new(),
                                });
                                if !date_str.is_empty() {
                                    if entry.first_date.is_empty() || date_str < entry.first_date {
                                        entry.first_date = date_str.clone();
                                    }
                                    if date_str > entry.last_date {
                                        entry.last_date = date_str;
                                    }
                                }
                                entry.sessions.insert(key.clone());
                            }
                            if let Some(ws) = project_path.as_deref().and_then(clean_workspace_name) {
                                let ws_entry =
                                    workspace_acc.entry(ws).or_insert_with(|| WorkspaceAcc {
                                        first_month: month,
                                        last_month: month,
                                        sessions: HashSet::new(),
                                    });
                                ws_entry.first_month = ws_entry.first_month.min(month);
                                ws_entry.last_month = ws_entry.last_month.max(month);
                                ws_entry.sessions.insert(key.clone());
                            }
                            if parse_local_hour(&occurred_at).is_some_and(|h| h >= 23 || h < 4) {
                                late_night_sessions.insert(key);
                            }
                        }
                    }
                }
            }

            let mut agent_spans: Vec<AnnualLetterAgentSpan> = agent_acc
                .into_iter()
                .map(|(source, acc)| AnnualLetterAgentSpan {
                    source,
                    first_date: acc.first_date,
                    last_date: acc.last_date,
                    session_count: acc.sessions.len() as i64,
                })
                .collect();
            agent_spans.sort_by(|left, right| {
                right
                    .session_count
                    .cmp(&left.session_count)
                    .then_with(|| left.source.cmp(&right.source))
            });

            let mut workspace_spans: Vec<AnnualLetterWorkspaceSpan> = workspace_acc
                .into_iter()
                .map(|(name, acc)| AnnualLetterWorkspaceSpan {
                    name,
                    first_month: acc.first_month,
                    last_month: acc.last_month,
                    session_count: acc.sessions.len() as i64,
                })
                .collect();
            workspace_spans.sort_by(|left, right| {
                right
                    .session_count
                    .cmp(&left.session_count)
                    .then_with(|| left.first_month.cmp(&right.first_month))
                    .then_with(|| left.name.cmp(&right.name))
            });
            workspace_spans.truncate(24);

            let month_counts: Vec<AnnualLetterMonthCount> = (1u32..=12)
                .map(|month| AnnualLetterMonthCount {
                    month,
                    count: month_buckets[(month - 1) as usize],
                })
                .collect();
            let active_months: Vec<u32> = month_counts
                .iter()
                .filter(|item| item.count > 0)
                .map(|item| item.month)
                .collect();
            let mut top_domains: Vec<AnnualLetterNamedCount> = domain_counts
                .into_iter()
                .map(|(name, count)| AnnualLetterNamedCount { name, count })
                .collect();
            top_domains.sort_by(|left, right| {
                right
                    .count
                    .cmp(&left.count)
                    .then_with(|| left.name.cmp(&right.name))
            });
            let all_domains = top_domains.clone();
            top_domains.truncate(6);

            Ok(AnnualLetterCorpus {
                year,
                year_l1,
                custom_memories,
                l2_snapshots,
                l3_profile,
                month_counts,
                active_months,
                top_domains,
                all_domains,
                agents: agent_set.into_iter().collect(),
                agent_spans,
                workspace_spans,
                session_count: year_sessions.len() as i64,
                active_days_count: active_days.len() as i64,
                late_night_session_count: late_night_sessions.len() as i64,
            })
        })
    }

    pub fn annual_letter_dialogue_rhythm(
        &self,
        year: i32,
    ) -> Result<AnnualLetterDialogueRhythm, String> {
        self.with_read_connection(|conn| {
            let range_start = format!("{}-12-30", year - 1);
            let range_end = format!("{}-01-02", year + 1);
            let year_prefix = format!("{year}-");

            let read_usage = || -> Result<(Vec<(String, u8, u8, i64, i64)>, i64), String> {
                let mut stmt = conn
                    .prepare(
                        "SELECT strftime('%Y-%m-%d', occurred_at, 'localtime') AS d,
                                CAST(strftime('%H', occurred_at, 'localtime') AS INTEGER) AS h,
                                CAST(strftime('%M', occurred_at, 'localtime') AS INTEGER) AS m,
                                MIN(CAST(strftime('%s', occurred_at) AS INTEGER)) AS ep,
                                COUNT(*) AS cnt,
                                COALESCE(SUM(input_tokens + output_tokens), 0) AS toks
                           FROM usage_records
                          WHERE occurred_at IS NOT NULL AND occurred_at >= ?1 AND occurred_at <= ?2
                          GROUP BY d, h, m
                          ORDER BY ep ASC",
                    )
                    .map_err(|error| error.to_string())?;
                let mut rows_out = Vec::new();
                let mut total_tokens = 0i64;
                let mapped = stmt
                    .query_map(params![range_start, range_end], |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, Option<i64>>(1)?,
                            row.get::<_, Option<i64>>(2)?,
                            row.get::<_, Option<i64>>(3)?,
                            row.get::<_, i64>(4)?,
                            row.get::<_, i64>(5)?,
                        ))
                    })
                    .map_err(|error| error.to_string())?;
                for row in mapped {
                    let (d, h, m, ep, cnt, toks) = row.map_err(|error| error.to_string())?;
                    let (Some(d), Some(h), Some(m), Some(ep)) = (d, h, m, ep) else {
                        continue;
                    };
                    if d.starts_with(&year_prefix) && (0..24).contains(&h) && (0..60).contains(&m) {
                        rows_out.push((d, h as u8, m as u8, ep, cnt));
                        total_tokens = total_tokens.saturating_add(toks.max(0));
                    }
                }
                Ok((rows_out, total_tokens))
            };

            let (usage_rows, usage_tokens) = read_usage()?;
            if !usage_rows.is_empty() {
                return Ok(compute_dialogue_rhythm_from_minutes(
                    &year_prefix,
                    &usage_rows,
                    usage_tokens,
                    "usage_records",
                ));
            }

            let mut stmt = conn
                .prepare(
                    "SELECT strftime('%Y-%m-%d', occurred_at, 'localtime') AS d,
                            CAST(strftime('%H', occurred_at, 'localtime') AS INTEGER) AS h,
                            CAST(strftime('%M', occurred_at, 'localtime') AS INTEGER) AS m,
                            MIN(CAST(strftime('%s', occurred_at) AS INTEGER)) AS ep,
                            COUNT(*) AS cnt
                       FROM agent_events
                      WHERE occurred_at IS NOT NULL AND occurred_at >= ?1 AND occurred_at <= ?2
                      GROUP BY d, h, m
                      ORDER BY ep ASC",
                )
                .map_err(|error| error.to_string())?;
            let mut event_rows = Vec::new();
            let mapped = stmt
                .query_map(params![range_start, range_end], |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                })
                .map_err(|error| error.to_string())?;
            for row in mapped {
                let (d, h, m, ep, cnt) = row.map_err(|error| error.to_string())?;
                let (Some(d), Some(h), Some(m), Some(ep)) = (d, h, m, ep) else {
                    continue;
                };
                if d.starts_with(&year_prefix) && (0..24).contains(&h) && (0..60).contains(&m) {
                    event_rows.push((d, h as u8, m as u8, ep, cnt));
                }
            }
            if !event_rows.is_empty() {
                return Ok(compute_dialogue_rhythm_from_minutes(
                    &year_prefix,
                    &event_rows,
                    0,
                    "agent_events",
                ));
            }
            Ok(AnnualLetterDialogueRhythm {
                source_table: "none".to_string(),
                ..Default::default()
            })
        })
    }

    pub fn annual_letter_list(&self, year: Option<i32>) -> Result<Vec<AnnualLetterRecord>, String> {
        self.with_read_connection(|conn| {
            if !table_present(conn)? {
                return Ok(Vec::new());
            }
            if let Some(target_year) = year {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, year, title, content, prompt, provider_id, provider_name,
                                model_name, mode, stage_count, memory_count, l2_snapshot_count,
                                has_l3_profile, active_months_json, evidence_summary_json, created_at
                           FROM annual_letters
                          WHERE year = ?1
                          ORDER BY created_at DESC",
                    )
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map([target_year], read_letter_row)
                    .map_err(|error| error.to_string())?;
                rows.collect::<Result<Vec<_>, _>>()
                    .map_err(|error| error.to_string())
            } else {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, year, title, content, prompt, provider_id, provider_name,
                                model_name, mode, stage_count, memory_count, l2_snapshot_count,
                                has_l3_profile, active_months_json, evidence_summary_json, created_at
                           FROM annual_letters
                          ORDER BY created_at DESC",
                    )
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map([], read_letter_row)
                    .map_err(|error| error.to_string())?;
                rows.collect::<Result<Vec<_>, _>>()
                    .map_err(|error| error.to_string())
            }
        })
    }

    pub fn annual_letter_get(&self, id: &str) -> Result<Option<AnnualLetterRecord>, String> {
        self.with_read_connection(|conn| {
            if !table_present(conn)? {
                return Ok(None);
            }
            conn.query_row(
                "SELECT id, year, title, content, prompt, provider_id, provider_name,
                        model_name, mode, stage_count, memory_count, l2_snapshot_count,
                        has_l3_profile, active_months_json, evidence_summary_json, created_at
                   FROM annual_letters
                  WHERE id = ?1",
                [id],
                read_letter_row,
            )
            .optional()
            .map_err(|error| error.to_string())
        })
    }

    pub fn annual_letter_latest_summary(
        &self,
        year: i32,
    ) -> Result<Option<AnnualLetterSummary>, String> {
        self.with_read_connection(|conn| {
            if !table_present(conn)? {
                return Ok(None);
            }
            conn.query_row(
                "SELECT id, year, title, model_name, provider_name, created_at, memory_count
                   FROM annual_letters
                  WHERE year = ?1
                  ORDER BY created_at DESC
                  LIMIT 1",
                [year],
                |row| {
                    Ok(AnnualLetterSummary {
                        id: row.get(0)?,
                        year: row.get(1)?,
                        title: row.get(2)?,
                        model_name: row.get(3)?,
                        provider_name: row.get(4)?,
                        created_at: row.get(5)?,
                        memory_count: row.get::<_, i64>(6)?.max(0) as u32,
                    })
                },
            )
            .optional()
            .map_err(|error| error.to_string())
        })
    }

    pub fn annual_letter_save(&self, record: &AnnualLetterRecord) -> Result<(), String> {
        let active_months_json =
            serde_json::to_string(&record.active_months).map_err(|error| error.to_string())?;
        let evidence_summary_json =
            serde_json::to_string(&record.evidence_summary).map_err(|error| error.to_string())?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        if !table_present(&conn)? {
            initialize(&conn)?;
        }
        conn.execute(
            "INSERT INTO annual_letters (
                id, year, title, content, prompt, provider_id, provider_name, model_name,
                mode, stage_count, memory_count, l2_snapshot_count, has_l3_profile,
                active_months_json, evidence_summary_json, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                record.id,
                record.year,
                record.title,
                record.content,
                record.prompt,
                record.provider_id,
                record.provider_name,
                record.model_name,
                record.mode,
                record.stage_count as i64,
                record.memory_count as i64,
                record.l2_snapshot_count as i64,
                if record.has_l3_profile { 1i64 } else { 0i64 },
                active_months_json,
                evidence_summary_json,
                record.created_at,
            ],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn annual_letter_delete(&self, id: &str) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        if !table_present(&conn)? {
            return Err("未找到对应的年度来信".into());
        }
        let changed = conn
            .execute("DELETE FROM annual_letters WHERE id = ?1", [id])
            .map_err(|error| error.to_string())?;
        if changed == 0 {
            return Err("未找到对应的年度来信".into());
        }
        Ok(())
    }

    pub fn annual_letter_monthly_summary_get(
        &self,
        year: i32,
        month: u32,
        provider_id: &str,
        model_name: &str,
        language: &str,
        content_hash: &str,
    ) -> Result<Option<String>, String> {
        self.with_read_connection(|conn| {
            if !table_present(conn)? {
                return Ok(None);
            }
            conn.query_row(
                "SELECT summary
                   FROM annual_letter_monthly_summaries
                  WHERE year = ?1
                    AND month = ?2
                    AND provider_id = ?3
                    AND model_name = ?4
                    AND language = ?5
                    AND content_hash = ?6",
                params![year, month as i64, provider_id, model_name, language, content_hash],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| error.to_string())
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn annual_letter_monthly_summary_put(
        &self,
        year: i32,
        month: u32,
        provider_id: &str,
        model_name: &str,
        language: &str,
        content_hash: &str,
        summary: &str,
        memory_count: u32,
    ) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| "telemetry store lock poisoned".to_string())?;
        if !table_present(&conn)? {
            initialize(&conn)?;
        }
        conn.execute(
            "INSERT INTO annual_letter_monthly_summaries (
                year, month, provider_id, model_name, language,
                content_hash, summary, memory_count, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(year, month, provider_id, model_name, language)
             DO UPDATE SET
                content_hash = excluded.content_hash,
                summary = excluded.summary,
                memory_count = excluded.memory_count,
                created_at = excluded.created_at",
            params![
                year,
                month as i64,
                provider_id,
                model_name,
                language,
                content_hash,
                summary,
                memory_count as i64,
                chrono::Utc::now().to_rfc3339(),
            ],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_local_year_month_and_hour_support_rfc3339_and_prefix() {
        assert_eq!(parse_local_year_month("2026-03"), Some((2026, 3)));
        assert_eq!(parse_local_year_month("2026-12-23"), Some((2026, 12)));
        assert_eq!(parse_local_year_month("invalid"), None);
        assert_eq!(parse_local_year_month("2026-13"), None);
        assert_eq!(parse_local_hour("2026-03-10T23:15:00"), Some(23));
        assert_eq!(parse_local_hour("2026-03-10 02:05:00"), Some(2));
        assert_eq!(parse_local_hour("bad"), None);
        assert_eq!(parse_local_ymd("2026-03-10"), Some((2026, 3, 10)));
        assert_eq!(parse_local_ymd("2026-12-23T12:00:00+08:00"), Some((2026, 12, 23)));
        assert_eq!(parse_local_ymd("2026-03"), None);
        assert_eq!(parse_local_ymd("2026-03-32"), None);
    }

    #[test]
    fn annual_letter_crud_and_corpus_exclude_plaza_and_keep_custom() {
        let store = TelemetryStore::in_memory();
        {
            let conn = store.conn.lock().unwrap();
            conn.execute_batch(
                "INSERT INTO local_memory_items
                    (id, source_event_key, ordinal, memory, memory_type, durability, source, session_id, user_defined, event_time, created_at, updated_at)
                 VALUES
                    ('local-l1:m1', 'ev1', 0, 'Jan memory', 'fact', 'short_term', 'claude', 's1', 0, '2026-01-15T10:00:00+00:00', '2026-01-15T10:00:00+00:00', '2026-01-15T10:00:00+00:00'),
                    ('local-l1:m1b', 'ev1b', 0, 'Same day Jan memory', 'fact', 'short_term', 'claude', 's1', 0, '2026-01-15T11:00:00+00:00', '2026-01-15T11:00:00+00:00', '2026-01-15T11:00:00+00:00'),
                    ('local-l1:m3', 'ev3', 0, 'Second day Jan memory', 'fact', 'short_term', 'claude', 's3', 0, '2026-01-20T10:00:00+00:00', '2026-01-20T10:00:00+00:00', '2026-01-20T10:00:00+00:00'),
                    ('local-l1:m2', 'ev2', 0, 'Other year memory', 'fact', 'short_term', 'codex', 's2', 0, '2025-11-10T10:00:00+00:00', '2025-11-10T10:00:00+00:00', '2025-11-10T10:00:00+00:00'),
                    ('local-user-l3:u1', 'user-1', 0, 'Custom durable memory', 'preference_candidate', 'long_term', 'user', 'user-defined:l3', 1, '2025-05-01T00:00:00+00:00', '2025-05-01T00:00:00+00:00', '2025-05-01T00:00:00+00:00'),
                    ('plaza:card1:0', 'plaza:card1', 0, 'Plaza card memory', 'fact', 'long_term', 'plaza', 'plaza:card1', 1, '2026-06-01T00:00:00+00:00', '2026-06-01T00:00:00+00:00', '2026-06-01T00:00:00+00:00');
                 INSERT INTO agent_events
                    (event_key, source, session_id, project_path, event_type, occurred_at, payload_json)
                 VALUES
                    ('ev-ws-1', 'claude', 's1', 'F:\\Projects\\Bridge', 'Stop', '2026-06-30T10:00:00+00:00', '{}'),
                    ('ev-ws-2', 'claude', 's2', 'F:\\Projects\\', 'Stop', '2026-08-12T10:00:00+00:00', '{}'),
                    ('ev-ws-3', 'codex', 's3', '/Users/desktop', 'Stop', '2026-09-01T10:00:00+00:00', '{}');",
            ).unwrap();
        }
        let corpus = store.annual_letter_corpus(2026).unwrap();
        assert_eq!(corpus.year_l1.len(), 3);
        assert_eq!(corpus.year_l1[0].id, "local-l1:m1");
        assert_eq!(corpus.custom_memories.len(), 1);
        assert_eq!(corpus.custom_memories[0].id, "local-user-l3:u1");
        assert_eq!(corpus.active_months, vec![1]);
        assert_eq!(corpus.active_days_count, 5);
        assert_eq!(corpus.agent_spans.len(), 2);
        assert_eq!(corpus.agent_spans[0].source, "claude");
        assert_eq!(corpus.agent_spans[0].session_count, 2);
        assert_eq!(corpus.agent_spans[0].first_date, "2026-06-30");
        assert_eq!(corpus.agent_spans[0].last_date, "2026-08-12");
        assert_eq!(corpus.workspace_spans.len(), 1);
        assert_eq!(corpus.workspace_spans[0].name, "Bridge");

        let record = AnnualLetterRecord {
            id: "letter:test-1".into(),
            year: 2026,
            title: "2026 年的一封信".into(),
            content: "# 2026 年的一封信\n\n你好。".into(),
            prompt: "写一封信".into(),
            provider_id: "p1".into(),
            provider_name: "Test".into(),
            model_name: "test-model".into(),
            mode: "single_pass".into(),
            stage_count: 1,
            memory_count: 2,
            l2_snapshot_count: 0,
            has_l3_profile: false,
            active_months: vec![1],
            evidence_summary: AnnualLetterEvidenceSummary {
                total_year_l1: 1,
                sampled_l1: 1,
                custom_l1: 1,
                ..Default::default()
            },
            created_at: "2026-12-23T08:00:00Z".into(),
        };
        store.annual_letter_save(&record).unwrap();
        assert_eq!(store.annual_letter_list(Some(2026)).unwrap().len(), 1);
        assert!(store.annual_letter_get("letter:test-1").unwrap().is_some());
        assert_eq!(
            store.annual_letter_latest_summary(2026).unwrap().unwrap().id,
            "letter:test-1"
        );
        let years = store.annual_letter_available_years(2026).unwrap();
        assert!(years.iter().any(|y| y.year == 2026 && y.letter_count == 1 && y.active_days_count == 5));
        assert!(years.iter().any(|y| y.year == 2025 && y.l1_count == 1 && y.active_days_count == 1));
        store.annual_letter_delete("letter:test-1").unwrap();
        assert!(store.annual_letter_list(Some(2026)).unwrap().is_empty());
        assert!(store.annual_letter_delete("letter:missing").is_err());
    }

    #[test]
    fn dialogue_rhythm_uses_sleep_gap_and_falls_back_to_agent_events() {
        // Synthetic minute sequence:
        // Day 1: 06:30 wakeup (first row) -> daytime -> 02:45 bedtime (followed by 5h gap)
        // Day 2: 04:59 -> 05:00 continuous all-nighter (only 60s gap; must NOT trigger fake 04:59/05:00!)
        let base = 1_760_000_000i64;
        let rows = vec![
            ("2026-10-10".into(), 6, 30, base, 3),
            ("2026-10-10".into(), 14, 0, base + 7 * 3600 + 30 * 60, 10),
            ("2026-10-10".into(), 22, 10, base + 15 * 3600 + 40 * 60, 5),
            ("2026-10-11".into(), 2, 45, base + 20 * 3600 + 15 * 60, 4),
            // 5h gap to 07:45
            ("2026-10-11".into(), 7, 45, base + 25 * 3600 + 15 * 60, 2),
            // Continuous overnight across 05:00 (gap = 60s, no sleep gap)
            ("2026-10-12".into(), 4, 59, base + 46 * 3600 + 29 * 60, 1),
            ("2026-10-12".into(), 5, 0, base + 46 * 3600 + 30 * 60, 1),
            ("2026-10-12".into(), 10, 0, base + 51 * 3600 + 30 * 60, 2),
        ];
        let rhythm = compute_dialogue_rhythm_from_minutes("2026-", &rows, 12345, "usage_records");
        assert_eq!(rhythm.usage_active_days, 3);
        assert_eq!(rhythm.peak_hour, Some(14));
        assert_eq!(rhythm.total_tokens, 12345);
        assert_eq!(
            rhythm.earliest_dialogue,
            Some(AnnualLetterDialogueMoment {
                date: "2026-10-10".into(),
                time: "06:30".into(),
            })
        );
        assert_eq!(
            rhythm.latest_dialogue,
            Some(AnnualLetterDialogueMoment {
                date: "2026-10-11".into(),
                time: "02:45".into(),
            })
        );

        // Verify fallback to agent_events when usage_records is empty
        let store = TelemetryStore::in_memory();
        {
            let ev_morning = chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2026, 11, 1, 8, 0, 0)
                .earliest()
                .unwrap()
                .with_timezone(&chrono::Utc)
                .to_rfc3339();
            let ev_night = chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2026, 11, 1, 22, 30, 0)
                .earliest()
                .unwrap()
                .with_timezone(&chrono::Utc)
                .to_rfc3339();
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO agent_events
                    (event_key, source, session_id, project_path, event_type, occurred_at, payload_json)
                 VALUES
                    ('ev-r1', 'claude', 's1', NULL, 'Stop', ?1, '{}'),
                    ('ev-r2', 'claude', 's1', NULL, 'Stop', ?2, '{}')",
                params![ev_morning, ev_night],
            )
            .unwrap();
        }
        let fallback = store.annual_letter_dialogue_rhythm(2026).unwrap();
        assert_eq!(fallback.source_table, "agent_events");
        assert_eq!(fallback.usage_active_days, 1);
        assert!(fallback.earliest_dialogue.is_some());
        assert!(fallback.latest_dialogue.is_some());
    }

    #[test]
    fn monthly_summary_cache_round_trips_and_invalidates_on_hash_change() {
        let store = TelemetryStore::in_memory();
        assert_eq!(
            store
                .annual_letter_monthly_summary_get(2026, 3, "p1", "m1", "zh", "hash-a")
                .unwrap(),
            None
        );

        store
            .annual_letter_monthly_summary_put(2026, 3, "p1", "m1", "zh", "hash-a", "三月总结内容", 12)
            .unwrap();
        assert_eq!(
            store
                .annual_letter_monthly_summary_get(2026, 3, "p1", "m1", "zh", "hash-a")
                .unwrap()
                .as_deref(),
            Some("三月总结内容")
        );
        // Hash mismatch invalidates cache hit
        assert_eq!(
            store
                .annual_letter_monthly_summary_get(2026, 3, "p1", "m1", "zh", "hash-b")
                .unwrap(),
            None
        );
        // Different language stays isolated
        assert_eq!(
            store
                .annual_letter_monthly_summary_get(2026, 3, "p1", "m1", "en", "hash-a")
                .unwrap(),
            None
        );
        // Overwrite with updated hash updates cached text
        store
            .annual_letter_monthly_summary_put(2026, 3, "p1", "m1", "zh", "hash-b", "三月更新版", 15)
            .unwrap();
        assert_eq!(
            store
                .annual_letter_monthly_summary_get(2026, 3, "p1", "m1", "zh", "hash-b")
                .unwrap()
                .as_deref(),
            Some("三月更新版")
        );
    }
}
