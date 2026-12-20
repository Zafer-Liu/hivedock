use super::*;

/// Extract critical technical identifiers (paths, ports, versions, ISO dates,
/// CLI flags, snake_case identifiers) that an automatic rewrite/merge must keep.
pub(crate) fn extract_critical_identifiers(text: &str) -> HashSet<String> {
    let mut ids = memory_refinement::dream_local::technical_ids(text);
    for raw in text.split(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | '`' | '，' | '。' | '；' | '（' | '）')
    }) {
        let token = raw.trim_end_matches(['.', ':', '!', '?']);
        let has_path = token.contains('/') || token.contains('\\');
        let has_version = token.starts_with(['v', 'V'])
            && token.as_bytes().get(1).is_some_and(|b| b.is_ascii_digit())
            && token.contains('.');
        let has_flag = token.starts_with("--") && token.len() > 2;
        let has_iso_date = token.len() == 10
            && token.as_bytes()[4] == b'-'
            && token.as_bytes()[7] == b'-'
            && token.bytes().filter(u8::is_ascii_digit).count() == 8;
        let has_snake_case = token.contains('_') && token.bytes().any(|b| b.is_ascii_alphabetic())
            && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if let Some((_, port)) = token.rsplit_once(':') {
            if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
                ids.insert(format!(":{port}"));
            }
        }
        if has_path || has_version || has_flag || has_iso_date || has_snake_case {
            ids.insert(token.to_string());
        }
    }
    ids
}

/// Fact-Preservation Guard: verifies that automatic `merge`/`rewrite` proposals
/// do not silently drop critical technical identifiers from their source memories.
pub(crate) fn preserves_critical_facts(action: &RefinementAction) -> bool {
    let mut required = HashSet::new();
    for orig in &action.originals {
        required.extend(extract_critical_identifiers(&orig.memory));
    }
    let actual = extract_critical_identifiers(&action.content);
    // Appending a different port while keeping the old one is not a faithful rewrite either.
    required.is_subset(&actual) && memory_refinement::dream_local::technical_ids(&action.content).is_subset(&required)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutoActionDecision {
    Skip,
    Apply,
    /// Apply merge to keep one refined L1, then purge unreferenced duplicate L0 bodies.
    ApplyMergeAndPurgeDupL0,
    /// Directly delete expired cold L1 and purge its unreferenced L0 body.
    DeleteExpiredL1L0,
}

/// Decide how a pending `RefinementAction` should be handled automatically
/// under the selected autonomy mode (`review_only` | `safe_auto` | `full_auto`).
/// In `full_auto`, deleting duplicate & expired L1/L0 is built in by default.
pub(crate) fn decide_auto_action(
    action: &RefinementAction,
    mode: &str,
    high_sim_pairs: &HashMap<(String, String), f32>,
    cold_ids: &HashSet<String>,
) -> AutoActionDecision {
    if action.status != "pending" || mode == "review_only" {
        return AutoActionDecision::Skip;
    }
    // Ordinary proposals are never enough to resolve conflicts: full-auto
    // adjudicates them separately after all groups have been published.
    if action.kind == "conflict" {
        return AutoActionDecision::Skip;
    }
    if action.durability == "long_term"
        && action.originals.iter().any(|m| m.durability != "long_term")
    {
        return AutoActionDecision::Skip;
    }

    let delete_l0_enabled = mode == "full_auto";

    match action.kind.as_str() {
        "metadata" => AutoActionDecision::Apply,
        "archive" => {
            if action.originals.len() == 1 && cold_ids.contains(&action.originals[0].id) {
                if delete_l0_enabled {
                    AutoActionDecision::DeleteExpiredL1L0
                } else {
                    AutoActionDecision::Apply
                }
            } else {
                AutoActionDecision::Skip
            }
        }
        "merge" => {
            if action.originals.len() < 2 || action.content.trim().is_empty() {
                return AutoActionDecision::Skip;
            }
            let mut settings = HashMap::new();
            for memory in &action.originals {
                if let Some(key) = memory_refinement::dream_local::timeline_key(&memory.memory) {
                    if settings.insert(key, &memory.memory).is_some_and(|prior| prior != &memory.memory) {
                        return AutoActionDecision::Skip;
                    }
                }
            }
            if !preserves_critical_facts(action) {
                return AutoActionDecision::Skip;
            }
            let primary = exact_key(&action.originals[0].memory);
            let all_exact = !primary.is_empty() && action.originals[1..]
                .iter().all(|m| exact_key(&m.memory) == primary);
            let all_high_sim = all_exact
                || action.originals.iter().enumerate().all(|(i, left)| {
                    action.originals[i + 1..].iter().all(|right| {
                        high_sim_pairs
                            .get(&pair_key(&left.id, &right.id))
                            .is_some_and(|&sim| sim >= SAFE_AUTO_MERGE_COSINE)
                    })
                });
            if !all_high_sim {
                return AutoActionDecision::Skip;
            }
            if delete_l0_enabled {
                AutoActionDecision::ApplyMergeAndPurgeDupL0
            } else {
                AutoActionDecision::Apply
            }
        }
        "rewrite" => {
            if mode == "full_auto"
                && !action.content.trim().is_empty()
                && preserves_critical_facts(action)
            {
                AutoActionDecision::Apply
            } else {
                AutoActionDecision::Skip
            }
        }
        _ => AutoActionDecision::Skip,
    }
}
