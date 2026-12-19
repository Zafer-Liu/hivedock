//! Resume large labels at a context keyset boundary. Only IDs, scores and
//! coverage are durable. Text, evidence and vectors are read from live sources.
use super::*;

type Vectors = HashMap<String, Vec<f32>>;

// Keep candidates per (anchor, label). The same anchor may need different
// neighbours in different domains. The final clustering rules remain shared.
#[derive(Default, Serialize, Deserialize)]
struct Neighbours {
    exact: Option<String>,
    timeline: Option<String>,
    session: Option<String>,
    lexical: Option<(usize, String)>,
    semantic: Vec<(f32, String)>,
}

impl Neighbours {
    fn add_vector(&mut self, id: &str, score: f32) {
        if !score.is_finite() || score < MEDIUM_SEMANTIC_THRESHOLD { return; }
        let rank = self.semantic.partition_point(|(s, key)| *s > score || (*s == score && key.as_str() < id));
        if rank < MAX_CLUSTER_CANDIDATES - 1 {
            self.semantic.insert(rank, (score, id.into()));
            self.semantic.truncate(MAX_CLUSTER_CANDIDATES - 1);
        }
    }

    fn into_ids(self) -> impl Iterator<Item = String> {
        self.exact.into_iter().chain(self.timeline).chain(self.session).chain(self.lexical.map(|(_, id)| id))
            .chain(self.semantic.into_iter().map(|(_, id)| id))
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Label {
    anchors: Vec<(usize, Neighbours)>,
    dimensions: Option<usize>,
    degraded: bool,
}

impl Label {
    // A missing peer also prevents otherwise warm anchors from comparing
    // against it. Never clear an earlier gap when a later page is warm.
    fn observe(&mut self, vector: Option<&Vec<f32>>) {
        match vector {
            Some(v) if !v.is_empty() => self.degraded |= *self.dimensions.get_or_insert(v.len()) != v.len(),
            _ => self.degraded = true,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Shortlist {
    key: String,
    after: String,
    done: bool,
    // Within this target page only. Never count a context row as a scanned target.
    #[serde(default)]
    compared: usize,
    #[serde(default)]
    updated_at_ms: Option<i64>,
    labels: BTreeMap<String, Label>,
}

impl Shortlist {
    fn restore(page: &Page) -> PageResult<Self> {
        let key = page.shortlist_key()?;
        if let Some(saved) = page.shortlist.as_deref().and_then(|s| serde_json::from_str::<Self>(s).ok()) {
            if saved.key == key && saved.labels.values().all(|l| l.anchors.iter().all(|(i, _)| *i < page.targets.len())) {
                return Ok(saved);
            }
        }
        let mut state = Self { key, ..Self::default() };
        for (index, target) in page.targets.iter().enumerate() {
            for label in &target.view.domains {
                if !label.is_empty() && label != "unclassified" {
                    state.labels.entry(label.clone()).or_default().anchors.push((index, Neighbours::default()));
                }
            }
        }
        Ok(state)
    }

    fn observe_states(&mut self, items: &[MemoryState], vectors: &Vectors) {
        for state in items {
            for domain in &state.view.domains {
                if let Some(label) = self.labels.get_mut(domain) {
                    label.observe(vectors.get(&state.view.id));
                }
            }
        }
    }

    fn shallow_targets(&self, targets: &[MemoryState]) -> HashSet<String> {
        self.labels.values().filter(|label| label.degraded).flat_map(|label| &label.anchors)
            .map(|(index, _)| targets[*index].view.id.clone()).collect()
    }
}

pub(super) fn collect(
    store: &TelemetryStore, scan: &Scan, page: &Page, vectors: &mut Vectors,
    gate: &mut impl FnMut() -> PageResult<Duration>,
    mut read_cache: impl FnMut(&TelemetryStore, &[(String, String)], &crate::memory_retrieval::RecallBudget) -> Vectors,
) -> PageResult<(Vec<MemoryState>, HashSet<String>)> {
    let mut cached = |items: &[(String, String)], remaining: Duration| {
        let budget = crate::memory_retrieval::RecallBudget::new(remaining.min(CACHE_READ_TIMEOUT));
        read_cache(store, items, &budget)
    };
    let mut state = Shortlist::restore(page)?;
    if state.labels.is_empty() { return Ok((Vec::new(), HashSet::new())); }
    let targets = &page.targets;
    let texts = |items: &[MemoryState]| items.iter().map(|m| (m.view.id.clone(), m.view.memory.clone())).collect::<Vec<_>>();
    if page.semantic {
        *vectors = cached(&texts(targets), gate()?);
        state.observe_states(targets, vectors);
    }
    let target_ids: HashSet<_> = targets.iter().map(|state| state.view.id.as_str()).collect();
    let timelines: Vec<_> = targets.iter().map(|state| memory_refinement::dream_local::timeline_key(&state.view.memory)).collect();
    let vocabulary: Vec<_> = targets.iter().map(|state| memory_refinement::terms(&state.view.memory)).collect();
    let label_list = serde_json::to_string(&state.labels.keys().collect::<Vec<_>>()).map_err(|e| e.to_string())?;
    while !state.done {
        gate()?;
        let rows = store.dream_context_page(scan, &label_list, &state.after)?;
        let context_vectors = if page.semantic && !vectors.is_empty() {
            let items: Vec<_> = rows.iter().filter(|row| !target_ids.contains(row.id.as_str()))
                .map(|row| (row.id.clone(), row.text.clone())).collect();
            if items.is_empty() { HashMap::new() } else { cached(&items, gate()?) }
        } else { HashMap::new() };
        for row in &rows {
            if target_ids.contains(row.id.as_str()) { continue; }
            state.compared += 1;
            let words = memory_refinement::terms(&row.text);
            let timeline = memory_refinement::dream_local::timeline_key(&row.text);
            let peer = context_vectors.get(&row.id);
            for domain in &row.domains {
                let Some(label) = state.labels.get_mut(domain) else { continue };
                if page.semantic { label.observe(peer); }
                for (index, best) in &mut label.anchors {
                    let anchor = &targets[*index].view;
                    if best.exact.is_none() && exact_key(&anchor.memory) == exact_key(&row.text) {
                        best.exact = Some(row.id.clone());
                    }
                    if best.timeline.is_none() && timeline.is_some() && timeline == timelines[*index] && anchor.memory != row.text {
                        best.timeline = Some(row.id.clone());
                    }
                    if best.session.is_none() && !anchor.session_id.is_empty() && anchor.session_id == row.session {
                        best.session = Some(row.id.clone());
                    }
                    if let (Some(a), Some(b)) = (vectors.get(&anchor.id), peer) {
                        best.add_vector(&row.id, dot_unit(a, b));
                    }
                    if words.len() >= 3 && vocabulary[*index].len() >= 3 {
                        let score = vocabulary[*index].intersection(&words).count();
                        if score >= 3 && best.lexical.as_ref().is_none_or(|(prev, _)| score > *prev) {
                            best.lexical = Some((score, row.id.clone()));
                        }
                    }
                }
            }
        }
        // Advance only after every row has contributed to the saved winners.
        if let Some(last) = rows.last() { state.after.clone_from(&last.id); }
        state.done = rows.len() < PAGE_SIZE;
        state.updated_at_ms = Some(Utc::now().timestamp_millis());
        store.dream_save_shortlist(scan, &state)?;
    }
    let mut ids: Vec<_> = state.labels.values_mut().flat_map(|label| &mut label.anchors)
        .flat_map(|(_, best)| std::mem::take(best).into_ids()).collect();
    ids.sort();
    ids.dedup();
    let mut context = Vec::new();
    for batch in ids.chunks(PAGE_SIZE) {
        gate()?;
        let items = store.dream_context_states(scan, batch)?;
        if page.semantic && !vectors.is_empty() {
            vectors.extend(cached(&texts(&items), gate()?));
            state.observe_states(&items, vectors);
        }
        context.extend(items);
    }
    Ok((context, state.shallow_targets(targets)))
}
