fn main() {
    for path in ["icons", "tauri.conf.json"] {
        println!("cargo:rerun-if-changed={path}");
    }
    if matches!(std::env::var("PROFILE").as_deref(), Ok("debug")) {
        // Cargo caches build-script output between the relay prebuild and
        // Tauri's cargo run. A new npm invocation alone must not change the
        // relay generation; source or dependency inputs must still advance it.
        for path in ["src", "Cargo.toml", "Cargo.lock", "mcp-launcher/src/installation.rs"] {
            println!("cargo:rerun-if-changed={path}");
        }
        println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
        let sequence = match std::env::var("SOURCE_DATE_EPOCH") {
            Ok(epoch) if !epoch.is_empty() => epoch.parse::<u64>().ok()
                .and_then(|seconds| seconds.checked_mul(1000))
                .filter(|sequence| *sequence > 0)
                .expect("Invalid relay build sequence in SOURCE_DATE_EPOCH"),
            _ => u64::try_from(std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System clock predates the Unix epoch")
                .as_millis()).expect("Relay build sequence overflow"),
        };
        println!("cargo:rustc-env=VIBE_MCP_RELAY_BUILD_SEQUENCE={sequence}");
    }
    tauri_build::build()
}
