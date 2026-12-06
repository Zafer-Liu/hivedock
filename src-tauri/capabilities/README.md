# Tauri capabilities

The desktop application's capability is defined inline in `../tauri.conf.json`.
This directory exists because Tauri registers it as a Cargo build-script input
even when no capability files are used. Leaving that input missing makes Cargo
rerun the build script on otherwise unchanged builds.
