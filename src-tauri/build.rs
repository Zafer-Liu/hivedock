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
    tauri_build::build();

    // Tauri passes OUT_DIR/resource.lib to bins only. Let the lib test
    // harness opt into the same resource without linking it twice on bins.
    if matches!(std::env::var("CARGO_CFG_TARGET_OS").as_deref(), Ok("windows"))
        && matches!(std::env::var("CARGO_CFG_TARGET_ENV").as_deref(), Ok("msvc"))
    {
        let out_dir = std::env::var("OUT_DIR").expect("Cargo sets OUT_DIR for build scripts");
        println!("cargo:rustc-link-search=native={out_dir}");
    }
}
