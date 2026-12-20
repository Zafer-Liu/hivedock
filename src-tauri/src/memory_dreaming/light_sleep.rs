use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SalienceTier {
    Hot,
    Warm,
    Cold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ClusterKind {
    Timeline = 0,
    ExactDuplicate = 1,
    HighSemantic = 2,
    Session = 3,
    MediumSemantic = 4,
    Lexical = 5,
    ColdArchive = 6,
}

pub(super) struct DreamCluster {
    pub(super) kind: ClusterKind,
    pub(super) domain: String,
    pub(super) batch: Vec<usize>,
    pub(super) targets: Vec<usize>,
    max_cosine: f32,
}

pub(super) struct LightSleepPlan {
    pub(super) clusters: Vec<DreamCluster>,
    pub(super) clean_skipped: Vec<(String, String, Option<i64>)>,
    pub(super) cold_ids: HashSet<String>,
    pub(super) high_sim_pairs: HashMap<(String, String), f32>,
    pub(super) exact_duplicates_found: usize,
    pub(super) semantic_clusters_found: usize,
    pub(super) session_clusters_found: usize,
    pub(super) cold_candidates_found: usize,
    pub(super) hot_memories_count: usize,
}

pub(super) fn exact_key(text: &str) -> &str {
    // Punctuation and case can carry facts (e.g. versions, paths and flags).
    text.trim()
}

pub(super) fn dot_unit(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

pub(super) fn pair_key(left: &str, right: &str) -> (String, String) {
    if left < right {
        (left.to_string(), right.to_string())
    } else {
        (right.to_string(), left.to_string())
    }
}

pub(crate) fn dream_recheck_at(memory: &RefinementMemory, now: DateTime<Utc>, shallow: bool) -> Option<i64> {
    // Provisional shallow coverage can be revisited after the cache warms.
    let shallow_retry = shallow.then(|| (now + ChronoDuration::days(7)).timestamp());
    let cold_transition = (memory.durability == "session")
        .then(|| memory.event_time.as_deref().unwrap_or(&memory.updated_at))
        .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
        .and_then(|ts| ts.checked_add_signed(ChronoDuration::days(COLD_SESSION_AGE_DAYS)))
        .map(|ts| ts.timestamp())
        .filter(|&ts| ts > now.timestamp());
    shallow_retry.into_iter().chain(cold_transition).min()
}

fn classify_salience(
    memory: &MemoryState,
    recall_count: i64,
    pinned: bool,
    now_utc: DateTime<Utc>,
) -> (f64, SalienceTier) {
    let ts_raw = memory.view.event_time.as_deref().unwrap_or(&memory.view.updated_at);
    let age_days = DateTime::parse_from_rfc3339(ts_raw)
        .map(|dt| (now_utc - dt.with_timezone(&Utc)).num_days().max(0))
        .unwrap_or(0);
    let decay = match memory.view.durability.as_str() {
        "long_term" => 1.0,
        "short_term" => (-(age_days as f64) / 45.0).exp(),
        _ => (-(age_days as f64) / 14.0).exp(),
    };
    let support = |field: &str| memory.importance.iter().filter_map(|row| row.get(field)?.as_u64()).max().unwrap_or(0);
    let sessions = support("supporting_sessions").max(memory.provenance.len() as u64).max(1);
    let agents = support("supporting_agents").max(1);
    let recall_term = ((1 + recall_count.max(0)) as f64).ln() / 3.0_f64.ln();
    let session_term = (1.0 + sessions as f64).ln() / 3.0_f64.ln();
    let score = (0.35 * recall_term.min(1.5)
        + 0.25 * session_term.min(1.5)
        + 0.25 * decay
        + if agents > 1 { 0.15 } else { 0.0 }
        + if pinned { 0.35 } else { 0.0 })
        .clamp(0.0, 1.5);
    let tier = if pinned || score >= 0.65 || recall_count >= 3 {
        SalienceTier::Hot
    } else if memory.view.durability == "session"
        && age_days >= COLD_SESSION_AGE_DAYS
        && recall_count == 0
        && sessions == 1 && agents == 1
    {
        SalienceTier::Cold
    } else {
        SalienceTier::Warm
    };
    (score, tier)
}

/// Re-evaluate the policy inside the writer transaction. Recall counters and
/// inherited provenance can change without changing the L1 content signature.
pub(crate) fn is_cold_session(memory: &MemoryState, recall_count: i64, pinned: bool) -> bool {
    !memory.protected && classify_salience(memory, recall_count, pinned, Utc::now()).1 == SalienceTier::Cold
}

/// Stage 1 (Light Sleep): Zero-LLM salience scoring, exact duplicate detection,
/// offline BGE vector clustering, same-session grouping, and clean skip filtering.
pub(super) fn build_light_sleep_plan(
    inventory: &[MemoryState],
    targets: &HashSet<usize>,
    signals: &HashMap<String, (i64, bool)>,
    vectors: &HashMap<String, Vec<f32>>,
    now_utc: DateTime<Utc>,
    cancel: &AtomicBool,
) -> LightSleepPlan {
    let mut plan = LightSleepPlan {
        clusters: Vec::new(),
        clean_skipped: Vec::new(),
        cold_ids: HashSet::new(),
        high_sim_pairs: HashMap::new(),
        exact_duplicates_found: 0,
        semantic_clusters_found: 0,
        session_clusters_found: 0,
        cold_candidates_found: 0,
        hot_memories_count: 0,
    };

    let mut salience_tiers = vec![SalienceTier::Warm; inventory.len()];
    for (idx, mem) in inventory.iter().enumerate() {
        let (recall, pinned) = signals.get(&mem.view.id).copied().unwrap_or((0, false));
        let (_, tier) = classify_salience(mem, recall, pinned, now_utc);
        salience_tiers[idx] = tier;
        if tier == SalienceTier::Hot {
            plan.hot_memories_count += 1;
        } else if tier == SalienceTier::Cold && targets.contains(&idx) {
            plan.cold_ids.insert(mem.view.id.clone());
            plan.cold_candidates_found += 1;
        }
    }

    let vocabulary: Vec<_> = inventory
        .iter()
        .map(|m| memory_refinement::terms(&m.view.memory))
        .collect();
    let exact_keys: Vec<_> = inventory
        .iter()
        .map(|m| exact_key(&m.view.memory))
        .collect();

    let mut groups = BTreeMap::<String, Vec<usize>>::new();
    for (idx, mem) in inventory.iter().enumerate() {
        let labels: HashSet<_> = mem
            .view
            .domains
            .iter()
            .filter(|id| !id.is_empty() && id.as_str() != "unclassified")
            .collect();
        if labels.is_empty() {
            groups.entry("unclassified".into()).or_default().push(idx);
        } else {
            for label in labels {
                groups.entry(label.to_string()).or_default().push(idx);
            }
        }
    }

    let mut queued_targets = HashSet::<usize>::new();

    for (domain, members) in groups {
        let mut pending: HashSet<usize> = members
            .iter()
            .copied()
            .filter(|idx| targets.contains(idx))
            .collect();
        if pending.is_empty() {
            continue;
        }
        if domain == "unclassified" {
            for idx in members.into_iter().filter(|idx| targets.contains(idx)) {
                let text_len = inventory[idx].view.memory.chars().count();
                let is_cold = salience_tiers[idx] == SalienceTier::Cold;
                if is_cold || text_len < 16 || text_len > 1200 || memory_refinement::dream_local::needs_metadata_fix(&inventory[idx].view) {
                    queued_targets.insert(idx);
                    plan.clusters.push(DreamCluster {
                        kind: if is_cold { ClusterKind::ColdArchive } else { ClusterKind::Lexical },
                        domain: domain.clone(),
                        batch: vec![idx],
                        targets: vec![idx],
                        max_cosine: 0.0,
                    });
                }
            }
            continue;
        }

        // Timeline candidates take precedence over duplicate cleanup. Do not
        // let later channels retire an unresolved source in the same job.
        let mut timelines = BTreeMap::<String, Vec<usize>>::new();
        for &index in &members {
            let memory = &inventory[index];
            if memory.protected || memory_refinement::dream_local::event_at(&memory.view).is_none() { continue; }
            if let Some(key) = memory_refinement::dream_local::timeline_key(&memory.view.memory) {
                timelines.entry(key).or_default().push(index);
            }
        }
        for mut group in timelines.into_values() {
            if group.len() < 2 { continue; }
            group.sort_by_key(|&idx| memory_refinement::dream_local::event_at(&inventory[idx].view));
            // One human decision owns the whole timeline. Overlapping chunks
            // would retire the bridge ID and invalidate the next decision.
            if !group[1..].iter().any(|&i| inventory[i].view.memory != inventory[group[0]].view.memory) { continue; }
            let selected: Vec<_> = group.iter().copied().filter(|i| pending.remove(i)).collect();
            if selected.is_empty() { continue; }
            queued_targets.extend(selected.iter().copied());
            plan.clusters.push(DreamCluster { kind: ClusterKind::Timeline, domain: domain.clone(),
                batch: group, targets: selected, max_cosine: 0.0 });
        }

        // Channel A: Exact/normalized duplicates within the same domain.
        let mut by_exact: HashMap<&str, Vec<usize>> = HashMap::new();
        for &idx in &members {
            if exact_keys[idx].chars().count() >= 8 {
                by_exact.entry(exact_keys[idx]).or_default().push(idx);
            }
        }
        for (_, dupes) in by_exact {
            if dupes.len() < 2 || !dupes.iter().any(|idx| pending.contains(idx)) {
                continue;
            }
            let mut batch_targets = Vec::new();
            let mut context = Vec::new();
            for idx in dupes {
                if batch_targets.len() < MAX_CLUSTER_TARGETS && pending.remove(&idx) {
                    batch_targets.push(idx);
                } else if !batch_targets.contains(&idx) && context.len() < 1 {
                    context.push(idx);
                }
            }
            if !batch_targets.is_empty() && batch_targets.len() + context.len() >= 2 {
                let mut batch = batch_targets.clone();
                batch.extend(context);
                for &t in &batch_targets {
                    queued_targets.insert(t);
                }
                plan.exact_duplicates_found += 1;
                plan.clusters.push(DreamCluster {
                    kind: ClusterKind::ExactDuplicate,
                    domain: domain.clone(),
                    batch,
                    targets: batch_targets,
                    max_cosine: 1.0,
                });
            }
        }

        // Channel B: Offline BGE vector neighbours (zero network).
        let vectorized: Vec<(usize, &Vec<f32>)> = members
            .iter()
            .filter_map(|&idx| vectors.get(&inventory[idx].view.id).map(|v| (idx, v)))
            .collect();
        if vectorized.len() >= 2 {
            // Page through the entire label, not a fixed prefix of recent
            // context. Keep only the best alternatives across page boundaries.
            for &(anchor, anchor_vec) in &vectorized {
                if !pending.contains(&anchor) { continue; }
                let mut sims = Vec::<(usize, f32)>::with_capacity(MAX_CLUSTER_CANDIDATES);
                for page in vectorized.chunks(256) {
                    // The caller discards partial plans before any checkpoint writes.
                    if cancel.load(Ordering::Acquire) { return plan; }
                    for &(other, other_vec) in page {
                        if other == anchor || inventory[other].protected { continue; }
                        let sim = dot_unit(anchor_vec, other_vec);
                        if sim < MEDIUM_SEMANTIC_THRESHOLD { continue; }
                        let rank = sims.partition_point(|&(idx, score)| score > sim || (score == sim && idx < other));
                        if rank < MAX_CLUSTER_CANDIDATES - 1 {
                            sims.insert(rank, (other, sim));
                            sims.truncate(MAX_CLUSTER_CANDIDATES - 1);
                        }
                    }
                }
                if sims.is_empty() { continue; }
                let max_cosine = sims[0].1;
                pending.remove(&anchor);
                let mut batch_targets = vec![anchor];
                let mut context = Vec::new();
                for (other, _) in sims {
                    if batch_targets.len() < MAX_CLUSTER_TARGETS && pending.remove(&other) {
                        batch_targets.push(other);
                    } else if !batch_targets.contains(&other)
                        && batch_targets.len() + context.len() < MAX_CLUSTER_CANDIDATES
                    {
                        context.push(other);
                    }
                }
                let mut batch = batch_targets.clone();
                batch.extend(context);
                for &t in &batch_targets {
                    queued_targets.insert(t);
                }
                // Only persist similarities actually needed for proposals.
                // Include peer-to-peer pairs, not just anchor-to-peer scores.
                for (position, &left) in batch.iter().enumerate() {
                    for &right in &batch[position + 1..] {
                        let a = &inventory[left].view.id;
                        let b = &inventory[right].view.id;
                        let score = dot_unit(&vectors[a], &vectors[b]);
                        if score >= SAFE_AUTO_MERGE_COSINE { plan.high_sim_pairs.insert(pair_key(a, b), score); }
                    }
                }
                plan.semantic_clusters_found += 1;
                plan.clusters.push(DreamCluster {
                    kind: if max_cosine >= HIGH_SEMANTIC_THRESHOLD {
                        ClusterKind::HighSemantic
                    } else {
                        ClusterKind::MediumSemantic
                    },
                    domain: domain.clone(),
                    batch,
                    targets: batch_targets,
                    max_cosine,
                });
            }
        }

        // Channel C: Same conversation (session_id) continuity clusters.
        let mut session_groups: HashMap<&str, Vec<usize>> = HashMap::new();
        for &idx in &members {
            let sid = inventory[idx].view.session_id.as_str();
            if !sid.is_empty() {
                session_groups.entry(sid).or_default().push(idx);
            }
        }
        for indices in session_groups.values_mut() {
            if indices.len() < 2 {
                continue;
            }
            indices.sort_by(|&a, &b| {
                let left = &inventory[a].view;
                let right = &inventory[b].view;
                left.ordinal
                    .cmp(&right.ordinal)
                    .then_with(|| left.event_time.cmp(&right.event_time))
                    .then_with(|| a.cmp(&b))
            });
            for (pos, &anchor) in indices.iter().enumerate() {
                if !pending.contains(&anchor) {
                    continue;
                }
                pending.remove(&anchor);
                let mut batch_targets = vec![anchor];
                let mut context = Vec::new();
                let mut peers: Vec<_> = indices
                    .iter()
                    .enumerate()
                    .filter(|&(_, &idx)| idx != anchor)
                    .map(|(i, &idx)| (i.abs_diff(pos), i, idx))
                    .collect();
                peers.sort_by_key(|&(d, i, _)| (d, i));
                for (_, _, idx) in peers {
                    if batch_targets.len() < MAX_CLUSTER_TARGETS && pending.remove(&idx) {
                        batch_targets.push(idx);
                    } else if !batch_targets.contains(&idx) && context.len() < 1 {
                        context.push(idx);
                    }
                }
                let mut batch = batch_targets.clone();
                batch.extend(context);
                for &t in &batch_targets {
                    queued_targets.insert(t);
                }
                plan.session_clusters_found += 1;
                plan.clusters.push(DreamCluster {
                    kind: ClusterKind::Session,
                    domain: domain.clone(),
                    batch,
                    targets: batch_targets,
                    max_cosine: 0.0,
                });
            }
        }

        // Channel D: Strong lexical neighbours (score >= 3) for unvectorized/fallback items.
        let mut postings: HashMap<&str, Vec<usize>> = HashMap::new();
        for &idx in &members {
            for word in &vocabulary[idx] {
                postings.entry(word.as_str()).or_default().push(idx);
            }
        }
        for &anchor in &members {
            if !pending.contains(&anchor) {
                continue;
            }
            let mut scores = HashMap::<usize, usize>::new();
            for word in &vocabulary[anchor] {
                if let Some(indices) = postings.get(word.as_str()) {
                    if indices.len() > 256 {
                        continue;
                    }
                    for &idx in indices {
                        if idx != anchor {
                            *scores.entry(idx).or_default() += 1;
                        }
                    }
                }
            }
            let mut neighbours: Vec<_> = scores.into_iter().filter(|(_, s)| *s >= 3).collect();
            neighbours.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            if !neighbours.is_empty() {
                pending.remove(&anchor);
                let mut batch_targets = vec![anchor];
                let mut context = Vec::new();
                for (idx, _) in neighbours {
                    if batch_targets.len() < MAX_CLUSTER_TARGETS && pending.remove(&idx) {
                        batch_targets.push(idx);
                    } else if !batch_targets.contains(&idx) && context.len() < 1 {
                        context.push(idx);
                    }
                }
                let mut batch = batch_targets.clone();
                batch.extend(context);
                for &t in &batch_targets {
                    queued_targets.insert(t);
                }
                plan.clusters.push(DreamCluster {
                    kind: ClusterKind::Lexical,
                    domain: domain.clone(),
                    batch,
                    targets: batch_targets,
                    max_cosine: 0.0,
                });
            }
        }

        // Channel E: isolated session summaries with known metadata or retention issues.
        for idx in pending.into_iter().filter(|&idx| salience_tiers[idx] == SalienceTier::Cold
            || memory_refinement::dream_local::needs_metadata_fix(&inventory[idx].view)) {
            queued_targets.insert(idx);
            plan.clusters.push(DreamCluster {
                kind: if salience_tiers[idx] == SalienceTier::Cold { ClusterKind::ColdArchive } else { ClusterKind::Lexical },
                domain: domain.clone(),
                batch: vec![idx],
                targets: vec![idx],
                max_cosine: 0.0,
            });
        }
    }

    // Anything still in `targets` that was NOT queued in any cluster is an isolated
    // warm/hot memory with normal length -> zero-LLM clean skip!
    for &idx in targets {
        if !queued_targets.contains(&idx) {
            let mem = &inventory[idx];
            plan.clean_skipped
                .push((mem.view.id.clone(), mem.signature.clone(), dream_recheck_at(&mem.view, now_utc, true)));
        }
    }

    // Publish temporal conflicts before any overlapping cleanup proposals.
    plan.clusters.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| {
                b.max_cosine
                    .partial_cmp(&a.max_cosine)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    plan
}
