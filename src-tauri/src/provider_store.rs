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
mod real_data_tests {
    use crate::provider_catalog::{apply_model_catalog_impl, fetch_models_dev};

    /// 真实库上验证：目录同步 → 成本回填 → 供应商聚合。
    /// cargo test --lib real_pricing_pipeline -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_pricing_pipeline() {
        use crate::telemetry_store::TelemetryStore;
        let store = TelemetryStore::new().expect("store");
        {
            let conn = store.conn.lock().unwrap();
            let _ = conn.execute_batch("PRAGMA busy_timeout=30000;");
            let started = std::time::Instant::now();
            match fetch_models_dev().and_then(|rows| apply_model_catalog_impl(&conn, &rows)) {
                Ok((added, _)) => println!("catalog sync added/updated={added} elapsed={:?}", started.elapsed()),
                Err(error) => println!("catalog sync failed (offline ok): {error}"),
            }
        }
        let started = std::time::Instant::now();
        let processed = store.recalculate_costs(false).expect("recalc");
        println!("recalc processed={processed} elapsed={:?}", started.elapsed());
        let summary = store.provider_usage_summary(None, None).expect("summary");
        println!("summary groups={}", summary.len());
        for row in summary.iter().take(12) {
            println!(
                "  {:?} {:?} in={} out={} cache={} cost={:.4} src={:?} n={}",
                row.provider_id, row.model, row.input_tokens, row.output_tokens,
                row.cached_tokens, row.cost_usd, row.pricing_source, row.record_count
            );
        }
        assert!(processed > 0, "回填应处理至少一行");
    }
}
