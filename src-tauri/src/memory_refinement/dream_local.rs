//! Deterministic Dreaming reviews. Only handle a cluster when the rule covers
//! the whole group; mixed or ambiguous groups stay on the ordinary model path.
use super::*;

pub(crate) fn needs_metadata_fix(memory: &RefinementMemory) -> bool {
    memory.memory_type == "summary" && memory.durability == "short_term"
}

fn same_scope(left: &RefinementMemory, right: &RefinementMemory) -> bool {
    let labels = |m: &RefinementMemory| m.domains.iter().filter(|id| !id.is_empty() && *id != "unclassified")
        .cloned().collect::<std::collections::BTreeSet<_>>();
    let domains = labels(left);
    !domains.is_empty() && domains == labels(right)
        && !left.source.is_empty() && left.source == right.source
        && !left.session_id.is_empty() && left.session_id != "unknown" && left.session_id == right.session_id
}

fn same_fact(left: &RefinementMemory, right: &RefinementMemory) -> bool {
    left.memory == right.memory && left.memory.trim() == left.memory && left.memory.chars().count() >= 8
        && left.memory_type == right.memory_type && left.durability == right.durability
        && !needs_metadata_fix(left) && same_scope(left, right)
        && left.event_time == right.event_time
        && !left.source_event_key.is_empty() && left.source_event_key == right.source_event_key
}

// Keep the numeric span and kind together: the timeline and automatic
// preservation checks must recognize exactly the same port/version forms.
fn technical_values(text: &str) -> Vec<(usize, usize, char)> {
    let mut found = Vec::new();
    for (start, marker) in text.char_indices() {
        let version = matches!(marker, 'v' | 'V');
        let prefix = &text[..start];
        let labeled_port = (matches!(marker, '=' | ' ') || marker == '口') &&
            (prefix.trim_end().ends_with("端口") || (marker == '口' && prefix.ends_with('端'))
                || prefix.split_whitespace().next_back().is_some_and(|word| word.eq_ignore_ascii_case("port")));
        if !version && !labeled_port && !matches!(marker, ':' | '：') { continue; }
        let mut prefix_end = start + marker.len_utf8();
        let mut suffix = &text[prefix_end..];
        if !version && marker != ' ' && marker != '口' {
            suffix = suffix.trim_start();
            prefix_end = text.len() - suffix.len();
        }
        let mut len = suffix.bytes().take_while(|c| c.is_ascii_digit() || (version && *c == b'.')).count();
        while len > 0 && suffix.as_bytes()[len - 1] == b'.' { len -= 1; }
        if len == 0 || suffix[len..].chars().next().is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_') { continue; }
        let value = &suffix[..len];
        if version {
            if !value.contains('.') || value.split('.').any(str::is_empty) { continue; }
        } else {
            let port = match value.parse::<u16>() { Ok(n) if n > 0 => n, _ => continue };
            // A changed meeting time such as 09:30 is not a service port.
            if matches!(marker, ':' | '：') && len == 2 && port < 60 {
                let hour = prefix.rsplit(|c: char| !c.is_ascii_digit()).next().unwrap_or("");
                let head = &prefix[..prefix.len() - hour.len()];
                if !head.ends_with('.') && hour.parse::<u8>().is_ok_and(|n| n < 24) { continue; }
            }
        }
        found.push((prefix_end, prefix_end + len, if version { marker } else { ':' }));
    }
    found
}

pub(crate) fn technical_ids(text: &str) -> HashSet<String> {
    technical_values(text).into_iter().map(|(start, end, kind)| format!("{kind}{}", &text[start..end])).collect()
}

/// One changing value in an otherwise identical subject nominates a conflict.
/// It never proves supersession, even when full-auto requests an AI verdict.
pub(crate) fn timeline_key(text: &str) -> Option<String> {
    let text = text.trim();
    let values = technical_values(text);
    let &[(start, end, _)] = values.as_slice() else { return None };
    if text[..start].chars().chain(text[end..].chars()).filter(|c| c.is_alphanumeric()).take(4).count() < 4 { return None; }
    Some(format!("{}<value>{}", &text[..start], &text[end..]))
}

pub(crate) fn event_at(memory: &RefinementMemory) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(memory.event_time.as_deref()?).ok().map(|at| at.with_timezone(&chrono::Utc))
}

fn temporal_proposal(states: &[MemoryState]) -> Option<Proposal> {
    let first = &states.first()?.view;
    let key = timeline_key(&first.memory)?;
    if states.len() < 2 || !states.iter().any(|s| s.view.memory != first.memory) { return None; }
    let mut timeline = Vec::new();
    for state in states {
        if timeline_key(&state.view.memory).as_ref() != Some(&key) { return None; }
        timeline.push((event_at(&state.view)?, &state.view));
    }
    timeline.sort_by_key(|(at, _)| *at);
    let latest = timeline.last()?.1;
    let unique_latest = timeline[timeline.len() - 2].0 < timeline.last()?.0;
    Some(Proposal {
        kind: "conflict".into(), memory_ids: timeline.iter().map(|(_, m)| m.id.clone()).collect(),
        content: latest.memory.clone(), memory_type: latest.memory_type.clone(), durability: latest.durability.clone(),
        reason: "同一设置在不同时间有多个端口或版本。".into(),
        evidence: timeline.iter().map(|(at, m)| format!("{} · {}", at.to_rfc3339(), m.source)).collect(),
        recommended_source_id: unique_latest.then(|| latest.id.clone()),
    })
}

fn local_proposal(states: &[MemoryState], cold: &HashSet<String>) -> Option<(&'static str, Proposal)> {
    let first = &states.first()?.view;
    if states.iter().any(|state| state.protected) || first.memory.trim().is_empty() || first.memory.chars().count() > 8000 {
        return None;
    }
    if let Some(proposal) = temporal_proposal(states) { return Some(("timeline", proposal)); }
    let (rule, kind, durability, reason) = if states.len() >= 2 && states[1..].iter().all(|m| same_fact(first, &m.view)) {
        ("exact", "merge", first.durability.as_str(), "同一会话内的正文、主题、类型、保留期限和事件时间一致")
    } else if states.len() == 1 && needs_metadata_fix(first) {
        ("metadata", "metadata", "session", "会话摘要的保留期限应为 session，不修改正文")
    } else if states.len() == 1 && cold.contains(&first.id) && first.memory_type == "summary"
        && first.durability == "session" && matches!(first.memory.trim(),
            "任务已完成" | "任务已完成。" | "会话已结束" | "会话已结束。" | "Task completed." | "Session ended.") {
        ("template", "archive", "session", "过期且未被召回的固定结束提示，不含其他正文")
    } else { return None };
    Some((rule, Proposal {
        kind: kind.into(), memory_ids: states.iter().map(|m| m.view.id.clone()).collect(),
        content: first.memory.clone(), memory_type: first.memory_type.clone(), durability: durability.into(),
        reason: reason.into(), evidence: states.iter().map(|m| m.view.id.clone()).collect(), recommended_source_id: None,
    }))
}

pub(crate) async fn review(
    store: &TelemetryStore, slot: &mut Option<StoredRun>, domain: &str, quality: &[usize], cold: &HashSet<String>,
) -> Result<bool, String> {
    let run = slot.as_ref().ok_or("缺少梦境工作记录")?;
    if !run.dreaming || run.dream_cluster.is_none() { return Ok(false); }
    if run.local_reviewed_cluster == run.dream_cluster { return Ok(true); }
    let proposal = local_proposal(&run.inventory, cold);
    // Only the deterministic time rule can exceed the six-ID model limit.
    // The whole chain is for human review, never a quadratic model request.
    let timeline = matches!(proposal.as_ref(), Some(("timeline", _)));
    let pairs = if timeline { HashSet::new() } else { allowed_pairs(run, &run.inventory, domain) };
    let quality_ids = pending_quality(run, quality);
    // Replayed clusters can already be fully covered by earlier decisions.
    if !timeline && pairs.is_empty() && quality_ids.is_empty() { return Ok(true); }
    let Some((rule, proposal)) = proposal else { return Ok(false) };
    if !timeline && proposal.memory_ids.len() > 1 && pairs.len() != proposal.memory_ids.len() * (proposal.memory_ids.len() - 1) / 2 {
        return Ok(false);
    }
    let store = store.clone();
    let domain = domain.to_string();
    let quality = quality.to_vec();
    on_run_io(slot, move |run| {
        store.refinement_sync_reviews(run)?;
        let current = store.refinement_current_candidates(&run.inventory)?;
        if timeline {
            // If a source changed during the read, replan rather than sending
            // an unbounded partial chain to the model or silently dropping it.
            if current.len() != run.inventory.len() || domain == "unclassified"
                || current.iter().any(|s| s.protected || !in_domain(&s.view, &domain)) {
                return Err("时间线来源已变化，请继续本轮重新核对".into());
            }
            let ids: HashSet<_> = proposal.memory_ids.iter().collect();
            let duplicate = run.view.actions.iter().any(|a| a.kind == "conflict" && a.originals.len() == ids.len()
                && a.originals.iter().all(|m| ids.contains(&m.id)));
            if !duplicate {
                let mut originals: Vec<_> = current.into_iter().map(|state| state.view).collect();
                originals.sort_by_key(event_at);
                run.view.actions.push(RefinementAction {
                    id: format!("local:timeline:{}", uuid::Uuid::new_v4()), kind: "conflict".into(), originals,
                    content: proposal.content, memory_type: proposal.memory_type, durability: proposal.durability,
                    reason: proposal.reason, evidence: proposal.evidence, recommended_source_id: proposal.recommended_source_id,
                    status: "pending".into(), message: None,
                });
            }
        } else {
            if current.len() != run.inventory.len() { return Ok(false); }
            let before = run.view.actions.len();
            accept_proposals(run, &current, vec![proposal], &domain, &pairs, &quality_ids);
            if run.view.actions.len() == before { return Ok(false); }
            let action = &mut run.view.actions[before];
            action.id = format!("local:{rule}:{}", action.id);
        }
        record_coverage(run, &pairs, &quality_ids, &quality);
        run.local_reviewed_cluster = run.dream_cluster;
        store.refinement_publish(run, &[])?;
        Ok(true)
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(id: &str, text: &str) -> MemoryState {
        MemoryState {
            view: RefinementMemory { id: id.into(), memory: text.into(), memory_type: "fact".into(),
                durability: "short_term".into(), source: "agent".into(), session_id: "s1".into(),
                source_event_key: "event".into(), ordinal: 0, event_time: None, updated_at: "now".into(),
                domains: vec!["project".into()], source_excerpt: None },
            row: serde_json::Value::Null, domains: vec![], provenance: vec![], layers: vec![], importance: vec![],
            signature: id.into(), protected: false,
        }
    }

    #[test]
    fn dream_local_duplicates_require_matching_scope_and_event() {
        let a = fixture("a", "HTTP port is :1420");
        let b = fixture("b", "HTTP port is :1420");
        let matches = |other| local_proposal(&[a.clone(), other], &HashSet::new()).is_some();
        assert!(matches(b.clone()));
        let mut changed = b.clone(); changed.view.domains.push("work".into()); assert!(!matches(changed));
        let mut changed = b.clone(); changed.view.source_event_key = "another".into(); assert!(!matches(changed));
        let mut changed = b.clone(); changed.view.memory.push('!'); assert!(!matches(changed));
        let mut changed = b.clone(); changed.view.session_id = "different".into(); assert!(!matches(changed));
        let mut changed = b; changed.protected = true; assert!(!matches(changed));
    }

    #[test]
    fn dream_timeline_uses_event_instants_and_never_proposes_an_automatic_merge() {
        let mut old = fixture("a", "Preview server on :1420");
        let mut new = fixture("b", "Preview server on :1421");
        old.view.event_time = Some("2026-01-01T09:00:00+08:00".into());
        new.view.event_time = Some("2026-01-01T02:00:00Z".into());
        let record = temporal_proposal(&[new.clone(), old.clone()]).unwrap();
        assert_eq!(record.kind, "conflict");
        assert_eq!(record.recommended_source_id.as_deref(), Some("b"));
        new.view.event_time = None;
        assert!(temporal_proposal(&[old, new]).is_none());
        assert_eq!(timeline_key("Tool v1.2.3").unwrap(), timeline_key("Tool v2.3.4").unwrap());
        assert_eq!(timeline_key("Server port 8080").unwrap(), timeline_key("Server port 9090").unwrap());
        assert!(timeline_key("Daily meeting at 09:30").is_none());
        assert!(timeline_key("服务默认端口 8080").is_some());
        assert!(timeline_key("Service :1420 on v1.2").is_none());
    }

    #[test]
    fn dream_local_template_is_whole_text_and_requires_cold_session() {
        let mut state = fixture("a", "任务已完成。");
        state.view.memory_type = "summary".into();
        let cold = HashSet::from(["a".to_string()]);
        assert_eq!(local_proposal(&[state.clone()], &cold).unwrap().1.kind, "metadata");
        state.view.durability = "session".into();
        assert!(local_proposal(&[state.clone()], &HashSet::new()).is_none());
        assert_eq!(local_proposal(&[state.clone()], &cold).unwrap().1.kind, "archive");
        state.view.memory.push_str("另有后续任务");
        assert!(local_proposal(&[state], &cold).is_none());
    }
}
