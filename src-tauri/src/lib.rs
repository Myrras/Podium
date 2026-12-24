//! The Podium desktop shell: a thin Tauri 2 IPC adapter over `podium-core`.
//!
//! This crate owns no orchestration logic — it (de)serializes command
//! arguments, holds the live application state, and forwards work to
//! `podium-core`. High-volume terminal data streams to the frontend over
//! per-attach `tauri::ipc::Channel`s.
//!
//! ## Logging & secrets
//! Logging is configured via `tauri-plugin-log` (a global `log` logger at
//! `INFO`); `tracing` events fall through to it (the `tracing/log` feature).
//! Terminal output and the MCP bearer token are never logged.

#![forbid(unsafe_code)]

mod commands;
mod error;
mod events;
mod state;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use tauri::{Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_log::{Target, TargetKind};

/// Global event the webview listens for to raise the "active processes" close
/// warning. Emitted when a close/exit is blocked because agents or terminals
/// are still running.
const CLOSE_REQUESTED_EVENT: &str = "window:close-requested";

use crate::state::AppState;

/// Build and run the Tauri application.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        // Native folder picker for opening projects.
        .plugin(tauri_plugin_dialog::init())
        // Native OS notifications (e.g. when an agent stalls needing input).
        .plugin(tauri_plugin_notification::init())
        // Persist window size/position across runs. Decorations excluded: its
        // on_window_ready restore runs after our own setup hook (see below)
        // and, with default StateFlags, would reassert the native title bar
        // on every launch — confirmed by a persisted `"decorated": true` in
        // .window-state.json overriding our fix every time.
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(
                    tauri_plugin_window_state::StateFlags::all()
                        - tauri_plugin_window_state::StateFlags::DECORATIONS,
                )
                .build(),
        )
        // Opens to-do links and markdown links in the OS default browser.
        .plugin(tauri_plugin_opener::init())
        // Logging sinks: stdout (dev), the per-OS log directory (support), and
        // the webview console (in-app diagnostics).
        .plugin(
            tauri_plugin_log::Builder::new()
                .level(tauri_plugin_log::log::LevelFilter::Info)
                .targets([
                    Target::new(TargetKind::Stdout),
                    Target::new(TargetKind::LogDir { file_name: None }),
                    Target::new(TargetKind::Webview),
                ])
                .build(),
        )
        .manage(AppState::new())
        // Warn before the red close button quits Podium while agents or
        // terminals are still running (exiting SIGKILLs every process group).
        // `prevent_close` keeps the window; the webview shows the warning and
        // calls `window_confirm_close` to go through with it. Cmd+Q / app-quit
        // takes the `RunEvent::ExitRequested` path below instead.
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let state = window.state::<AppState>();
                if state.force_close.load(Ordering::SeqCst)
                    || !state.orchestrator.has_active_agents_or_terminals()
                {
                    return;
                }
                api.prevent_close();
                if let Err(e) = window.emit(CLOSE_REQUESTED_EVENT, ()) {
                    tracing::warn!("failed to emit close-requested to webview: {e}");
                }
            }
        })
        .setup(|app| {
            // macOS: native menu bar with Settings… (⌘,) in the app menu; the
            // other platforms use the in-app title-bar gear instead. The menu
            // item emits a Tauri event the frontend listens for.
            #[cfg(target_os = "macos")]
            {
                use tauri::menu::{MenuBuilder, MenuItem, SubmenuBuilder};

                let settings = MenuItem::with_id(
                    app,
                    "settings",
                    "Settings\u{2026}", // "Settings…"
                    true,
                    Some("CmdOrCtrl+,"),
                )?;
                let app_menu = SubmenuBuilder::new(app, "Podium")
                    .about(None)
                    .separator()
                    .item(&settings)
                    .separator()
                    .services()
                    .separator()
                    .hide()
                    .hide_others()
                    .show_all()
                    .separator()
                    .quit()
                    .build()?;
                // Setting a custom menu replaces the default one, so Edit must
                // be re-added or Cmd+C/V/X stop working in the webview.
                let edit_menu = SubmenuBuilder::new(app, "Edit")
                    .undo()
                    .redo()
                    .separator()
                    .cut()
                    .copy()
                    .paste()
                    .separator()
                    .select_all()
                    .build()?;
                let menu = MenuBuilder::new(app)
                    .item(&app_menu)
                    .item(&edit_menu)
                    .build()?;
                app.set_menu(menu)?;
                app.on_menu_event(|app, event| {
                    if event.id() == "settings" {
                        let _ = app.emit("menu:open-settings", ());
                    }
                });
            }

            // Fix the backend (native, or WSL on Windows) before anything
            // can spawn: the MCP server, the assistant and the projects the
            // frontend reopens all run through it.
            init_backend(&app.path().app_data_dir()?);

            // Forward core lifecycle events to the webview for the app's
            // whole lifetime.
            let state = app.state::<AppState>();
            events::spawn_forwarder(app.handle().clone(), Arc::clone(&state.orchestrator));
            // Per-project to-dos persist in the app data dir (keyed by
            // project root, so they survive restarts).
            state
                .orchestrator
                .set_todos_path(app.path().app_data_dir()?.join("todos.json"));
            // Per-project scratchpads persist the same way, keyed by project
            // root.
            state
                .orchestrator
                .set_scratchpads_path(app.path().app_data_dir()?.join("scratchpads.json"));
            // The last Git board per project and scope, so it paints at once.
            state
                .orchestrator
                .set_boards_path(app.path().app_data_dir()?.join("boards.json"));
            // The assistant's Responses list outlives a restart (and the
            // blank conversation every launch starts with): items are the
            // user's to clear.
            state
                .orchestrator
                .set_responses_path(app.path().app_data_dir()?.join("assistant-responses.json"));
            // Jobs and their threads outlive a restart.
            state
                .orchestrator
                .set_jobs_path(app.path().app_data_dir()?.join("jobs.json"));
            // Global agent settings (command override + default args per
            // adapter, merge mode) persist in the app data dir too.
            state
                .orchestrator
                .set_agent_settings_path(app.path().app_data_dir()?.join("agents.json"));
            // Remembered agent session ids (for resuming across restarts)
            // persist alongside the other app-data-dir stores.
            state
                .orchestrator
                .set_session_memory_path(app.path().app_data_dir()?.join("session_memory.json"));
            // The personal assistant's headless CLI child runs in the app
            // data dir: a stable, writable cwd that is not one of the user's
            // projects (it is workspace-wide, not per project). Its
            // transcript (`assistant.json`) and the user's rules
            // (`rules.json`) live there too.
            state
                .orchestrator
                .configure_assistant(podium_core::AssistantConfig {
                    command: "claude".to_string(),
                    cwd: Some(app.path().app_data_dir()?),
                    data_dir: Some(app.path().app_data_dir()?),
                });
            // The assistant's sub-agents run in a folder of Podium's own, not
            // in one of the user's projects. Without it the assistant simply
            // cannot start sub-agents, so a failure is logged, not fatal.
            // Claude Code's folder trust for it is pre-accepted in the user's
            // Claude Code config, so no sub-agent waits on that dialog.
            state
                .orchestrator
                .set_claude_config(podium_core::agent::folder_trust::claude_global_config());
            if let Err(e) = state
                .orchestrator
                .set_assistant_workspace(app.path().app_data_dir()?.join("assistant-workspace"))
            {
                tracing::warn!("could not set up the assistant workspace: {e}");
            }
            // Every launch starts the assistant on a blank conversation: the
            // panel starts fresh, and a transcript
            // replayed from days ago is mostly noise. The rules
            // survive this, and are what carries continuity instead.
            // `block_on` rather than a spawned task: `setup` runs on the main
            // thread with no reactor of its own (spawning a bare `tokio` task
            // here once aborted the app), and the clear must be done *before*
            // the frontend asks for the transcript — a task racing that call
            // would replay the old conversation into a fresh panel. There is
            // no session to kill this early, so this only rewrites one file.
            // Nothing runs yet, so there are no sub-agents to keep or stop.
            tauri::async_runtime::block_on(state.orchestrator.assistant_new_conversation(false));
            // With the assistant turned off (Settings → Assistant) nothing
            // below starts a session: the watcher's nudges and sweeps are
            // dropped one by one while the setting is off.
            // Watch the workspace on the assistant's behalf: agents waiting
            // or crashed become Responses items, and a slower lane sweeps the
            // user's external sources (Slack, Teams) for messages waiting for
            // them. Nothing is written to the chat. Spawned from inside the async runtime:
            // `setup` runs on the main thread, where the watcher's
            // `tokio::spawn` has no reactor and aborts the app.
            let orchestrator = Arc::clone(&state.orchestrator);
            tauri::async_runtime::spawn(async move {
                podium_core::proactivity::spawn(
                    &orchestrator,
                    podium_core::ProactivityConfig::default(),
                );
            });
            // From here on a job gets its agent. After the jobs file and the
            // assistant's setup above, which it reads.
            state.orchestrator.start_dispatcher();
            // And keeps it. Before the frontend opens a project, which brings
            // agents back. `block_on` for the runtime, as above.
            tauri::async_runtime::block_on(async {
                let config = podium_core::JobWatchConfig::default();
                state.orchestrator.watch_jobs(config);
            });
            // Remove agents that have been exited for the configured time
            // (Settings → Agents, default 5 minutes, 0 = never). Same reason
            // as above for spawning it from inside the runtime.
            let orchestrator = Arc::clone(&state.orchestrator);
            tauri::async_runtime::spawn(async move {
                // Tells agents on jobs that they work in the same files.
                orchestrator.watch_overlaps();
                podium_core::agent::cleanup::spawn(
                    &orchestrator,
                    podium_core::AgentCleanupConfig::default(),
                );
            });
            // Start the built-in MCP server (ephemeral localhost port, per-run
            // bearer token). Agents get the URL + token via 0600 config files
            // under `{app_data_dir}/mcp`, which is wiped on every start. A
            // failure is logged but not fatal: Podium works without MCP.
            // `block_on`, not a spawned task: the frontend's startup
            // `project_open` can restore remembered agents, and one spawned
            // before the MCP connect info is set would run its whole life
            // without Podium's MCP config, session name or identity. Binding
            // a localhost port is quick; the server's own serve loop is a
            // task on the runtime, so it keeps running after this returns.
            let orchestrator = Arc::clone(&state.orchestrator);
            let config_dir = app.path().app_data_dir()?.join("mcp");
            match tauri::async_runtime::block_on(podium_core::mcp::start(orchestrator, config_dir))
            {
                Ok(server) => {
                    *state.mcp.lock().expect("mcp state lock poisoned") = Some(server);
                }
                Err(e) => tracing::error!("failed to start mcp server: {e}"),
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::project::project_open,
            commands::project::project_close,
            commands::project::project_list,
            commands::project::project_config_reload,
            commands::project::project_rename,
            commands::project::project_set_sections,
            commands::project::project_set_color,
            commands::project::project_reorder,
            commands::project::project_just_recipes,
            commands::project::project_open_in_warp,
            commands::recents::recents_list,
            commands::recents::recents_remove,
            commands::workspace::workspace_list,
            commands::workspace::workspace_remove,
            commands::process::process_add,
            commands::process::process_remove,
            commands::process::process_list,
            commands::process::process_git_branch,
            commands::process::process_report_waiting,
            commands::process::process_report_viewing,
            commands::process::process_activity,
            commands::process::process_rename,
            commands::process::process_start,
            commands::process::process_stop,
            commands::process::process_restart,
            commands::process::process_write,
            commands::process::process_resize,
            commands::process::process_attach,
            commands::assistant::assistant_send,
            commands::assistant::assistant_transcript,
            commands::assistant::assistant_new_conversation,
            commands::assistant::assistant_memory_get,
            commands::assistant::assistant_memory_set,
            commands::assistant::rules_list,
            commands::assistant::rule_add,
            commands::assistant::rule_put,
            commands::assistant::rule_remove,
            commands::assistant::assistant_autonomy_get,
            commands::assistant::assistant_autonomy_set,
            commands::assistant::assistant_enabled_get,
            commands::assistant::assistant_enabled_set,
            commands::assistant::assistant_proactivity_get,
            commands::assistant::assistant_proactivity_set,
            commands::assistant::assistant_polling_get,
            commands::assistant::assistant_polling_set,
            commands::assistant::assistant_colleagues_get,
            commands::assistant::assistant_colleague_trust,
            commands::assistant::assistant_colleague_auto_answer,
            commands::assistant::assistant_on_it_text_set,
            commands::assistant::assistant_colleague_remove,
            commands::assistant::assistant_resolve_proposal,
            commands::assistant::assistant_queue_edit,
            commands::assistant::assistant_queue_send_now,
            commands::assistant::assistant_queue_remove,
            commands::assistant::assistant_interrupt,
            commands::assistant::assistant_responses_list,
            commands::assistant::assistant_set_response_state,
            commands::assistant::assistant_response_reply,
            commands::assistant::assistant_subagents_list,
            commands::assistant::assistant_subagent_stop,
            commands::backend::backend_settings_get,
            commands::backend::backend_settings_set_wsl_distro,
            commands::backend::backend_settings_set_native_drive_projects,
            commands::backend::backend_wsl_networking_mode,
            commands::agent::adapters_list,
            commands::agent::agent_spawn,
            commands::agent::agent_settings_get,
            commands::agent::agent_settings_set_adapter,
            commands::agent::agent_settings_set_default_adapter,
            commands::agent::agent_settings_set_merge_mode,
            commands::agent::agent_settings_set_suggest_worktree,
            commands::agent::agent_settings_set_remember_sessions,
            commands::agent::agent_settings_set_remove_exited_after,
            commands::mcp::mcp_status,
            commands::mcp::mcp_clients_status,
            commands::mcp::mcp_client_install,
            commands::todo::todo_list,
            commands::todo::todo_list_archived,
            commands::todo::todo_set_archived,
            commands::todo::todo_add,
            commands::todo::todo_set_done,
            commands::todo::todo_update,
            commands::todo::todo_comment,
            commands::todo::todo_comment_update,
            commands::todo::todo_comment_remove,
            commands::todo::todo_add_link,
            commands::todo::todo_remove_link,
            commands::todo::todo_remove,
            commands::todo::todo_unassign,
            commands::scratchpad::scratchpad_list,
            commands::scratchpad::scratchpad_list_archived,
            commands::scratchpad::scratchpad_add,
            commands::scratchpad::scratchpad_update_content,
            commands::scratchpad::scratchpad_update_title,
            commands::scratchpad::scratchpad_add_tag,
            commands::scratchpad::scratchpad_remove_tag,
            commands::scratchpad::scratchpad_set_archived,
            commands::scratchpad::scratchpad_remove,
            commands::scratchpad::scratchpad_unassign,
            commands::window::window_confirm_close,
            commands::issues::issues_board,
            commands::issues::issues_board_cached,
            commands::issues::issues_board_move,
            commands::issues::issues_board_unassign,
            commands::issues::issues_settings_get,
            commands::issues::issues_setup_save,
            commands::issues::issues_setup_remove,
            commands::issues::issues_project_setup_set,
            commands::jobs::jobs_list,
            commands::jobs::job_get,
            commands::jobs::job_create,
            commands::jobs::job_send,
            commands::jobs::job_answer,
            commands::jobs::job_allow_changes,
            commands::jobs::job_outgoing_send,
            commands::jobs::job_outgoing_settle,
            commands::jobs::job_seen,
            commands::jobs::job_reopen,
            commands::worktree::worktree_list,
            commands::worktree::worktree_remove,
            commands::worktree::worktree_open_in_warp,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|app_handle, event| match event {
        // Cmd+Q / app-quit path (the window's CloseRequested guard covers the
        // red close button). Warn instead of quitting while agents or
        // terminals run, unless the user already confirmed via
        // `window_confirm_close`.
        RunEvent::ExitRequested { api, .. } => {
            let state = app_handle.state::<AppState>();
            if !state.force_close.load(Ordering::SeqCst)
                && state.orchestrator.has_active_agents_or_terminals()
            {
                api.prevent_exit();
                if let Some(window) = app_handle.get_webview_window("main") {
                    if let Err(e) = window.emit(CLOSE_REQUESTED_EVENT, ()) {
                        tracing::warn!("failed to emit close-requested to webview: {e}");
                    }
                }
            }
        }
        RunEvent::Exit => {
            // NOTE: `{app_data_dir}/mcp` (server.json + per-agent configs)
            // is intentionally left in place — it is wiped and rewritten on
            // the next start, and the stdio bridge polls it to reconnect.
            // Best effort: stop the MCP server and SIGTERM every managed
            // process group before the app dies (the SIGKILL escalation may
            // not get to run).
            let state = app_handle.state::<AppState>();
            if let Ok(guard) = state.mcp.lock() {
                if let Some(server) = guard.as_ref() {
                    server.stop();
                }
            }
            let orchestrator = Arc::clone(&state.orchestrator);
            tauri::async_runtime::block_on(orchestrator.shutdown());
        }
        _ => {}
    });
}

/// Read `backend.json` from the app data dir and fix this run's backend
/// ([`podium_core::platform::init_wsl`]). A missing or corrupt file is the
/// native backend; off Windows a configured distro is ignored.
fn init_backend(app_data_dir: &std::path::Path) {
    let settings =
        podium_core::backend_settings::load(&app_data_dir.join(commands::backend::BACKEND_FILE));
    podium_core::platform::init_wsl(
        settings.wsl_distro.as_deref(),
        settings.native_drive_projects,
    );
    if let Some(wsl) = podium_core::platform::wsl() {
        tracing::info!(
            "WSL backend: running processes in distro {} (Windows-drive projects native: {})",
            wsl.distro(),
            wsl.native_drive_projects()
        );
    }
}

/// The 0600 `mcp/server.json` (URL + token of the running MCP server) in the
/// app data dir; `PODIUM_APP_DATA_DIR` overrides that dir for non-standard
/// setups. Mirrors Tauri's `app_data_dir` ({data_dir}/{identifier}) without
/// booting a Tauri app; the identifier matches `tauri.conf.json`.
fn server_json_path() -> Option<std::path::PathBuf> {
    std::env::var_os("PODIUM_APP_DATA_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::data_dir().map(|dir| dir.join("com.podium.app")))
        .map(|dir| dir.join("mcp").join("server.json"))
}

/// Run the `mcp-bridge` subcommand: a headless stdio ↔ streamable-HTTP proxy
/// external MCP clients launch instead of connecting to the built-in server
/// directly (its port and bearer token rotate every app run). Connection
/// details come from [`server_json_path`].
pub fn run_mcp_bridge() -> std::process::ExitCode {
    use std::process::ExitCode;

    let Some(server_json) = server_json_path() else {
        eprintln!("podium mcp-bridge: could not resolve the app data directory");
        return ExitCode::FAILURE;
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("podium mcp-bridge: failed to start async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    // stdout is the MCP protocol channel — only stderr may carry text.
    match runtime.block_on(podium_core::mcp::bridge::run_stdio(server_json)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("podium mcp-bridge: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Run the `todo-title` / `scratchpad-create` subcommands (`args` starts at
/// the subcommand): one-shot MCP calls for statuslines and hooks.
pub fn run_cli(args: &[String]) -> std::process::ExitCode {
    use podium_core::mcp::cli::{self, Command};
    use std::io::Read;
    use std::process::ExitCode;

    let command = match cli::parse(args, |key| std::env::var(key).ok()) {
        Ok(command) => command,
        // todo-title stays silent: a statusline must never show an error.
        Err(_) if args[0] == "todo-title" => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("podium {}: {e}", args[0]);
            return ExitCode::FAILURE;
        }
    };
    let Some(server_json) = server_json_path() else {
        if matches!(command, Command::TodoTitle { .. }) {
            return ExitCode::SUCCESS;
        }
        eprintln!("podium scratchpad-create: could not resolve the app data directory");
        return ExitCode::FAILURE;
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        eprintln!("podium {}: failed to start async runtime", args[0]);
        return ExitCode::FAILURE;
    };
    match command {
        Command::TodoTitle { process_id } => {
            // A statusline polls every few seconds: never hang it on a
            // stuck server.
            // The timer needs the runtime, so build it inside `block_on`.
            let title = runtime.block_on(async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    cli::todo_title(server_json, &process_id),
                )
                .await
            });
            if let Ok(Some(title)) = title {
                println!("{title}");
            }
            ExitCode::SUCCESS
        }
        Command::ScratchpadCreate { project_id, title } => {
            let mut body = String::new();
            if let Err(e) = std::io::stdin().read_to_string(&mut body) {
                eprintln!("podium scratchpad-create: could not read stdin: {e}");
                return ExitCode::FAILURE;
            }
            match runtime.block_on(cli::scratchpad_create(
                server_json,
                &project_id,
                &title,
                &body,
            )) {
                Ok(id) => {
                    println!("{id}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("podium scratchpad-create: {e}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}
