//! Native turn boundaries that can be paired with provider usage observations.
use super::{get_str, normalize_occurred_at, TranscriptUsageRecord, UsageTurnTiming};
use chrono::DateTime;
use serde_json::Value;
use std::collections::HashMap;

pub(super) fn attach_turn_timing(
    records: &mut [TranscriptUsageRecord], mut indices: Vec<usize>, start: &str, end: &str,
) {
    let (Ok(start), Ok(end_time)) = (DateTime::parse_from_rfc3339(start.trim()), DateTime::parse_from_rfc3339(end.trim())) else { return };
    let duration_ms = end_time.timestamp_millis() - start.timestamp_millis();
    if duration_ms <= 0 { return; }
    let Some(completed_at) = normalize_occurred_at(Some(end)) else { return };
    indices.sort_unstable();
    indices.dedup();
    let Some(&anchor) = indices.last() else { return };
    let Some(model) = records[anchor].model.as_deref().map(str::trim).filter(|model| !model.is_empty()) else { return };
    let output_tokens = indices.iter().try_fold(0_i64, |sum, &index| {
        let row = &records[index];
        if row.model.as_deref().map(str::trim) != Some(model) || row.output_tokens < 0 {
            return None;
        }
        // A timestamped usage observation outside the window belongs to a
        // different request, even if an ID was reused by the host.
        if let Some(time) = row.occurred_at.as_deref().and_then(|time| DateTime::parse_from_rfc3339(time).ok()) {
            if time < start || time > end_time { return None; }
        }
        sum.checked_add(row.output_tokens)
    });
    if let Some(output_tokens) = output_tokens.filter(|tokens| *tokens > 0) {
        records[anchor].turn_timing = Some(UsageTurnTiming { completed_at, duration_ms, output_tokens });
    }
}

/// Claude names the active branch by UUID ancestry. Give the stop receipt only
/// the usage on that branch, not abandoned responses or subagent ledgers.
pub(super) struct ClaudeTurnTiming {
    root: String,
    started_at: String,
    record_start: usize,
    nodes: HashMap<String, (String, Option<usize>)>,
}

impl ClaudeTurnTiming {
    pub(super) fn observe(turn: &mut Option<Self>, entry: &Value, records: &mut [TranscriptUsageRecord]) {
        let kind = get_str(entry, &["type"]);
        let timestamp = get_str(entry, &["timestamp"]);
        let uuid = get_str(entry, &["uuid"]);
        if kind == Some("user") && get_str(entry, &["promptId"]).is_some_and(|id| !id.is_empty())
            && entry.get("sourceToolAssistantUUID").is_none()
            && entry.get("isMeta").and_then(Value::as_bool) != Some(true)
        {
            *turn = uuid.zip(timestamp).map(|(root, started_at)| Self {
                root: root.to_string(), started_at: started_at.to_string(), record_start: records.len(), nodes: HashMap::new(),
            });
            return;
        }
        let Some(active) = turn.as_mut() else { return };
        let Some(parent) = get_str(entry, &["parentUuid"]) else { return };
        if parent != active.root.as_str() && !active.nodes.contains_key(parent) { return; }

        if kind == Some("system") && get_str(entry, &["subtype"]) == Some("stop_hook_summary")
            && entry.get("preventedContinuation").and_then(Value::as_bool) == Some(false)
        {
            let mut node = parent;
            let mut indices = Vec::new();
            while let Some((parent, record)) = active.nodes.get(node) {
                indices.extend(record.iter().copied());
                node = parent;
            }
            if let Some(end) = timestamp {
                attach_turn_timing(records, indices, &active.started_at, end);
            }
            *turn = None;
        } else if let Some(uuid) = uuid.filter(|id| *id != active.root) {
            active.nodes.entry(uuid.to_string()).or_insert_with(|| (parent.to_string(), None));
        }
    }

    pub(super) fn record(&mut self, entry: &Value, index: usize) {
        if index < self.record_start { return; }
        if let Some((_, record)) = get_str(entry, &["uuid"]).and_then(|id| self.nodes.get_mut(id)) {
            *record = Some(index);
        }
    }
}

#[derive(Default)]
pub(super) struct WorkBuddyTurnTimings(HashMap<String, RequestTiming>);

struct RequestTiming {
    start: String,
    end: Option<String>,
    ambiguous: bool,
    indices: Vec<usize>,
}

impl WorkBuddyTurnTimings {
    pub(super) fn discard_unfinished(&mut self) { self.0.retain(|_, turn| turn.end.is_some()); }

    fn start(&mut self, id: &str, time: Option<&str>) {
        if let Some(turn) = self.0.get_mut(id) {
            turn.ambiguous |= time != Some(turn.start.as_str());
        } else if let Some(time) = time {
            self.0.insert(id.to_string(), RequestTiming { start: time.to_string(), end: None, ambiguous: false, indices: Vec::new() });
        }
    }

    fn end(&mut self, id: &str, time: Option<&str>) {
        if let Some(turn) = self.0.get_mut(id) { turn.end = time.map(str::to_string); }
    }

    pub(super) fn observe<'a>(&mut self, entry: &'a Value, time: Option<&str>, has_output: bool) -> Option<&'a str> {
        let provider = entry.get("providerData")?;
        let id = get_str(provider, &["conversationRequestId"]).filter(|id| !id.is_empty())?;
        match (get_str(entry, &["type"]), get_str(entry, &["role"])) {
            (Some("message"), Some("user")) if provider.get("startsNewUserRequest").and_then(Value::as_bool) == Some(true) => self.start(id, time),
            (Some("message"), Some("assistant")) => {
                self.end(id, time.filter(|_| has_output && get_str(entry, &["status"]) == Some("completed")));
            }
            (Some("function_call" | "function_call_result" | "reasoning"), _) => self.end(id, None),
            _ => {}
        }
        Some(id)
    }

    pub(super) fn record(&mut self, id: Option<&str>, index: usize) {
        if let Some(turn) = id.and_then(|id| self.0.get_mut(id)) { turn.indices.push(index); }
    }

    pub(super) fn finish(self, records: &mut [TranscriptUsageRecord]) {
        for turn in self.0.into_values() {
            if let Some(end) = turn.end.filter(|_| !turn.ambiguous) {
                attach_turn_timing(records, turn.indices, &turn.start, &end);
            }
        }
    }
}
