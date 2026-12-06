#![cfg_attr(windows, windows_subsystem = "windows")]

// Preserve old absolute paths without running another copy of the old desktop
// code. Inherited stdin/stdout also preserve the legacy stdio MCP entry points.
fn main() {
    use std::process::Command;
    let result = std::env::current_exe().and_then(|path| {
        Command::new(path.with_file_name("hivedock.exe"))
            .args(std::env::args_os().skip(1))
            .status()
    });
    match result {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("Could not start HiveDock: {error}");
            std::process::exit(1);
        }
    }
}
