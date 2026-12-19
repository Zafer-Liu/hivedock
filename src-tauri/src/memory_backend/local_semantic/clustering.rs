//! Zero-network offline vector reader for Memory Dreaming Light Sleep clustering.
//! Reads only warm cached vectors from `memory-semantic-vectors.sqlite3`, never
//! starts a local runtime, never acquires a build lease, and never calls HTTP.
use super::*;

/// Returns unit-normalized cached vectors keyed by `memory_id`.
/// Missing cache files or uncached entries are omitted cleanly so Dreaming
/// degrades to exact-duplicate + session + lexical clustering without error.
pub(super) fn load_cached_vectors(
    value: Value,
    items: &[(String, String)],
    budget: &RecallBudget,
) -> Result<HashMap<String, Vec<f32>>, String> {
    if items.is_empty() {
        return Ok(HashMap::new());
    }
    let config = Config::parse(value)?;
    let Some((conn, _)) = open_interactive_cache(budget)? else {
        return Ok(HashMap::new());
    };
    let docs: Vec<SemanticMemory> = items
        .iter()
        .map(|(id, memory)| SemanticMemory {
            id: id.clone(),
            memory: memory.clone(),
            memory_type: String::new(),
            score: None,
        })
        .collect();
    let outcome = interactive_cached_outcome(&conn, &config, &docs, budget)?;
    if outcome.vectors.is_empty() {
        return Ok(HashMap::new());
    }
    let mut normalized = HashMap::with_capacity(outcome.vectors.len());
    for (item, sig) in items.iter().zip(&outcome.signatures) {
        budget.remaining()?;
        let Some(vector) = outcome.vectors.get(sig) else { continue };
        let norm: f32 = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
        if !norm.is_finite() || norm <= 1e-12 {
            continue;
        }
        let unit: Vec<f32> = vector.iter().map(|v| v / norm).collect();
        normalized.insert(item.0.clone(), unit);
    }
    Ok(normalized)
}
