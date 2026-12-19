//! Catalog refresh cadence helpers for background model pricing updates.
use crate::telemetry_store::TelemetryStore;

const CATALOG_SYNC_KEY: &str = "provider.catalog.last_sync_ms";

pub fn catalog_sync_needed(store: &TelemetryStore) -> bool {
    let last: i64 = store
        .app_setting_get::<i64>(CATALOG_SYNC_KEY)
        .unwrap_or(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    now - last > 24 * 3600 * 1000
}

pub fn mark_catalog_synced(store: &TelemetryStore) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let _ = store.app_setting_set(CATALOG_SYNC_KEY, &now);
}

#[cfg(test)]
mod tests {
    use super::TelemetryStore;
    use crate::provider_catalog::{apply_model_catalog_impl, ModelPrice};

    #[test]
    fn pricing_pipeline_backfills_once_and_aggregates_cached_usage() {
        let store = TelemetryStore::in_memory();
        let catalog = vec![("fixture-provider".into(), "fixture-model".into(), Some(ModelPrice {
            input_per_mtok: 2.0,
            output_per_mtok: 8.0,
            cache_read_per_mtok: Some(1.0),
            cache_write_per_mtok: None,
        }))];
        {
            let conn = store.conn.lock().unwrap();
            // Usage arrives before the catalog. Both rows start unpriced.
            conn.execute_batch(
                "INSERT INTO usage_records (record_id, source, session_id, occurred_at, model,
                    record_kind, input_tokens, output_tokens, cached_tokens, origin) VALUES
                 ('a','codex','s1','2026-01-01T01:00:00Z','fixture-model','response',1000000,125000,250000,'test'),
                 ('b','codex','s2','2026-01-01T02:00:00Z','fixture-model','response',500000,250000,0,'test');"
            ).unwrap();
            assert_eq!(apply_model_catalog_impl(&conn, &catalog).unwrap().0, 1);
        }

        assert_eq!(store.recalculate_costs(false).unwrap(), 2);
        let check_summary = || {
            let summary = store.provider_usage_summary(None, None).unwrap();
            assert_eq!(summary.len(), 1);
            let row = &summary[0];
            assert_eq!(row.provider_id.as_deref(), Some("fixture-provider"));
            assert_eq!(row.model.as_deref(), Some("fixture-model"));
            assert_eq!(row.pricing_source.as_deref(), Some("models_dev"));
            assert_eq!(row.record_count, 2);
            assert_eq!((row.input_tokens, row.output_tokens, row.cached_tokens), (1_500_000, 375_000, 250_000));
            // Codex includes cache reads in input: 1.25 × 2 + 0.375 × 8 + 0.25 × 1.
            assert!((row.cost_usd - 5.75).abs() < 1e-9, "unexpected cost: {}", row.cost_usd);
        };
        check_summary();
        assert_eq!(store.recalculate_costs(false).unwrap(), 0);
        check_summary();
    }
}
