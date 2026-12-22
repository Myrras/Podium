// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    // `Podium mcp-bridge` runs the headless stdio ↔ HTTP MCP bridge instead
    // of the GUI: external MCP clients launch it with a config line that
    // never changes across app restarts.
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("mcp-bridge") => return podium_lib::run_mcp_bridge(),
        // One-shot MCP calls for statuslines and hooks.
        Some("todo-title" | "scratchpad-create") => return podium_lib::run_cli(&args),
        _ => {}
    }
    podium_lib::run();
    std::process::ExitCode::SUCCESS
}
