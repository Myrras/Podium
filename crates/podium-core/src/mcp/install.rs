//! Registering Podium's stdio MCP bridge with external agent CLIs.
//!
//! Three clients are supported today:
//! - **Claude Code**: `claude mcp add --scope user --transport stdio podium
//!   -- <podium-exe> mcp-bridge`.
//! - **Auggie**: `auggie mcp add podium --command <podium-exe> --args
//!   mcp-bridge --replace`.
//! - **Claude desktop app**: has no CLI, so Podium adds `mcpServers.podium`
//!   to its `claude_desktop_config.json` itself. That file is the user's and
//!   may hold secrets: only our own entry changes, a file that does not parse
//!   is left alone, and its contents never reach a log or an error message.
//!
//! For the CLIs, everything shells out via the user's login shell (like adapter
//! availability probing) so shell-profile PATH edits (nvm, homebrew, …) are
//! honoured. In WSL-backend mode that shell runs inside the distro, so the
//! registration lands in the distro's `claude`/`auggie`, and the exe path
//! is its `/mnt/c/…` spelling: WSL clients start the Windows bridge through
//! interop. Command output is discarded and only exit statuses inspected,
//! with one exception: Auggie has no `get <name>` subcommand, so its
//! installed-check reads `auggie mcp list --json` on stdout to find the
//! `podium` entry. That listing never carries the bearer token (the bridge
//! reads it from `server.json`) and is inspected in memory, never logged.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::error::{CoreError, CoreResult};
use crate::platform::quote_arg as quote;
use crate::platform::{run_shell_ok as login_shell_ok, run_shell_stdout as login_shell_stdout};

/// The server name Podium registers under in external clients.
pub const SERVER_NAME: &str = "podium";

/// Registration state of Podium's bridge in an external client's CLI.
#[derive(Debug, Clone, Copy)]
pub struct ClientStatus {
    /// Whether the client's CLI binary resolves on the login-shell PATH (the
    /// desktop app: whether its config folder exists).
    pub cli_available: bool,
    /// Whether a `podium` MCP server entry is registered.
    pub installed: bool,
}

/// Probe the Claude Code CLI: is it on PATH, and is `podium` registered?
pub fn claude_status() -> ClientStatus {
    let cli_available = login_shell_ok(&crate::platform::command_exists_query("claude"));
    let installed = cli_available && login_shell_ok(&format!("claude mcp get {SERVER_NAME}"));
    ClientStatus {
        cli_available,
        installed,
    }
}

/// The `claude mcp add …` command line that registers the bridge, exactly as
/// [`claude_install`] runs it (also shown in the UI for manual use).
pub fn claude_add_command(exe: &Path) -> CoreResult<String> {
    let exe = quote(&crate::platform::backend_path(exe)?)?;
    Ok(format!(
        "claude mcp add --scope user --transport stdio {SERVER_NAME} -- {exe} mcp-bridge"
    ))
}

/// Register the bridge with Claude Code, replacing any existing `podium`
/// entry first (so re-runs and moved binaries just work).
pub fn claude_install(exe: &Path) -> CoreResult<()> {
    if !login_shell_ok(&crate::platform::command_exists_query("claude")) {
        return Err(CoreError::Config(
            "Claude Code CLI (`claude`) not found on PATH".to_string(),
        ));
    }
    // Best-effort: fails harmlessly when no entry exists yet.
    login_shell_ok(&format!("claude mcp remove --scope user {SERVER_NAME}"));
    if !login_shell_ok(&claude_add_command(exe)?) {
        return Err(CoreError::Config(
            "`claude mcp add` failed to register Podium".to_string(),
        ));
    }
    Ok(())
}

/// The `auggie mcp add …` command line that registers the bridge, exactly as
/// [`auggie_install`] runs it (also shown in the UI for manual use).
pub fn auggie_add_command(exe: &Path) -> CoreResult<String> {
    let exe = quote(&crate::platform::backend_path(exe)?)?;
    Ok(format!(
        "auggie mcp add {SERVER_NAME} --command {exe} --args mcp-bridge --replace"
    ))
}

/// Whether a `podium` entry appears in `auggie mcp list --json`. Auggie has no
/// `get <name>` subcommand, so we parse the JSON listing (`{"servers":[…]}`)
/// off stdout and match by name — the listing carries no secrets.
fn auggie_installed() -> bool {
    #[derive(Deserialize)]
    struct Entry {
        name: String,
    }
    #[derive(Deserialize)]
    struct Listing {
        #[serde(default)]
        servers: Vec<Entry>,
    }
    login_shell_stdout("auggie mcp list --json")
        .and_then(|out| serde_json::from_str::<Listing>(&out).ok())
        .map(|listing| listing.servers.iter().any(|s| s.name == SERVER_NAME))
        .unwrap_or(false)
}

/// Probe the Auggie CLI: is it on PATH, and is `podium` registered?
pub fn auggie_status() -> ClientStatus {
    let cli_available = login_shell_ok(&crate::platform::command_exists_query("auggie"));
    let installed = cli_available && auggie_installed();
    ClientStatus {
        cli_available,
        installed,
    }
}

/// Register the bridge with Auggie. `--replace` overwrites any existing
/// `podium` entry, so re-runs and moved binaries just work.
pub fn auggie_install(exe: &Path) -> CoreResult<()> {
    if !login_shell_ok(&crate::platform::command_exists_query("auggie")) {
        return Err(CoreError::Config(
            "Auggie CLI (`auggie`) not found on PATH".to_string(),
        ));
    }
    if !login_shell_ok(&auggie_add_command(exe)?) {
        return Err(CoreError::Config(
            "`auggie mcp add` failed to register Podium".to_string(),
        ));
    }
    Ok(())
}

/// The Claude desktop app's config file. `None` when the environment names no
/// home folder.
// shortcut: %APPDATA% only; a Microsoft Store (MSIX) install may read a
// virtualised copy instead, look there too if users hit it.
fn claude_desktop_config() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support")
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(".config")
    };
    Some(base.join("Claude").join("claude_desktop_config.json"))
}

/// Podium's entry: how the desktop app starts the bridge. It runs natively
/// also in WSL-backend mode, so the path is not translated.
fn claude_desktop_entry(exe: &Path) -> CoreResult<Value> {
    let exe = exe
        .to_str()
        .ok_or_else(|| CoreError::Config("the app path is not valid UTF-8".to_string()))?;
    Ok(json!({ "command": exe, "args": ["mcp-bridge"] }))
}

/// The config at `path`; an absent file is an empty one. Anything Podium
/// cannot safely write back is an error that names no contents.
fn read_desktop_config(path: &Path) -> CoreResult<Map<String, Value>> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(e.into()),
    };
    serde_json::from_str(&raw).map_err(|_| {
        CoreError::Config(
            "the Claude app's claude_desktop_config.json is not valid JSON; fix it first, Podium \
             left it unchanged"
                .to_string(),
        )
    })
}

fn claude_desktop_status(config: Option<&Path>) -> ClientStatus {
    ClientStatus {
        cli_available: config.and_then(Path::parent).is_some_and(Path::is_dir),
        installed: config
            .and_then(|path| read_desktop_config(path).ok())
            .is_some_and(|c| {
                c.get("mcpServers")
                    .and_then(|s| s.get(SERVER_NAME))
                    .is_some()
            }),
    }
}

/// Add (or refresh) Podium's entry in the desktop app's config at `config`,
/// keeping everything else in it.
fn claude_desktop_install(config: Option<&Path>, exe: &Path) -> CoreResult<()> {
    let config = config
        .filter(|path| path.parent().is_some_and(Path::is_dir))
        .ok_or_else(|| CoreError::Config("the Claude desktop app was not found".to_string()))?;
    // Follow a symlinked config (a dotfiles repo), so the rename below
    // replaces the real file and not the link.
    let path = match std::fs::symlink_metadata(config) {
        Ok(_) => config.canonicalize()?,
        Err(_) => config.to_path_buf(),
    };
    let mut root = read_desktop_config(&path)?;
    let not_an_object = || {
        CoreError::Config(
            "`mcpServers` in the Claude app's config is not an object; Podium left it unchanged"
                .to_string(),
        )
    };
    let entry = root
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(not_an_object)?
        .entry(SERVER_NAME)
        .or_insert_with(|| json!({}));
    let ours = claude_desktop_entry(exe)?;
    match (entry.as_object_mut(), ours) {
        // Keeps what the user added to the entry, such as `env`.
        (Some(entry), Value::Object(ours)) => entry.extend(ours),
        (_, ours) => *entry = ours,
    }
    let json = serde_json::to_string_pretty(&root)
        .map_err(|_| CoreError::Config("could not encode the Claude app's config".to_string()))?;

    // Private temp file beside it, then a rename: never a torn file, and
    // never looser permissions than the original's.
    let tmp = path.with_extension(format!("podium-{}.tmp", uuid::Uuid::new_v4().simple()));
    let written = crate::agent::write_private(&tmp, &json)
        .and_then(|()| match std::fs::metadata(&path) {
            Ok(meta) => std::fs::set_permissions(&tmp, meta.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| std::fs::rename(&tmp, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(written?)
}

/// One external MCP client Podium can register its stdio bridge with. The
/// per-client behaviour (status probe, add command, install) is dispatched by
/// [`id`](Self::id) below, so this is the single source of truth for which
/// clients Podium supports.
#[derive(Debug, Clone, Copy)]
pub struct McpClient {
    /// Stable identifier surfaced to the UI (e.g. `"claude-code"`).
    pub id: &'static str,
    /// Human-readable name for the settings card.
    pub display_name: &'static str,
}

/// The Claude Code client.
pub const CLAUDE_CODE: McpClient = McpClient {
    id: "claude-code",
    display_name: "Claude Code",
};

/// The Auggie client.
pub const AUGGIE: McpClient = McpClient {
    id: "auggie",
    display_name: "Auggie",
};

/// The Claude desktop app.
pub const CLAUDE_DESKTOP: McpClient = McpClient {
    id: "claude-desktop",
    display_name: "Claude desktop app",
};

/// Every external client Podium can register with, in display order.
pub static CLIENTS: &[McpClient] = &[CLAUDE_CODE, AUGGIE, CLAUDE_DESKTOP];

/// Look up a supported client by its stable id.
pub fn client(id: &str) -> Option<McpClient> {
    CLIENTS.iter().copied().find(|c| c.id == id)
}

impl McpClient {
    /// Current PATH + registration state for this client.
    pub fn status(&self) -> ClientStatus {
        match self.id {
            "claude-code" => claude_status(),
            "auggie" => auggie_status(),
            "claude-desktop" => claude_desktop_status(claude_desktop_config().as_deref()),
            _ => ClientStatus {
                cli_available: false,
                installed: false,
            },
        }
    }

    /// The registration command line (shown in the UI, run by [`Self::install`]);
    /// for the desktop app, the config it adds.
    pub fn add_command(&self, exe: &Path) -> CoreResult<String> {
        match self.id {
            "claude-code" => claude_add_command(exe),
            "auggie" => auggie_add_command(exe),
            "claude-desktop" => Ok(json!({
                "mcpServers": { SERVER_NAME: claude_desktop_entry(exe)? }
            })
            .to_string()),
            _ => Err(CoreError::InvalidInput("unknown MCP client".to_string())),
        }
    }

    /// Register Podium's bridge with this client.
    pub fn install(&self, exe: &Path) -> CoreResult<()> {
        match self.id {
            "claude-code" => claude_install(exe),
            "auggie" => auggie_install(exe),
            "claude-desktop" => claude_desktop_install(claude_desktop_config().as_deref(), exe),
            _ => Err(CoreError::InvalidInput("unknown MCP client".to_string())),
        }
    }

    /// The CLI command that lists registered servers, shown in the card hint;
    /// `None` for a client without a CLI.
    pub fn check_command(&self) -> Option<&'static str> {
        match self.id {
            "claude-code" => Some("claude mcp list"),
            "auggie" => Some("auggie mcp list"),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn add_command_is_plain_for_simple_paths() {
        let cmd = claude_add_command(&PathBuf::from("/usr/local/bin/podium")).unwrap();
        assert_eq!(
            cmd,
            "claude mcp add --scope user --transport stdio podium -- /usr/local/bin/podium mcp-bridge"
        );
    }

    #[cfg(unix)]
    #[test]
    fn add_command_quotes_paths_with_spaces() {
        let cmd =
            claude_add_command(&PathBuf::from("/Applications/My Podium.app/MacOS/Podium")).unwrap();
        let tokens = shlex::split(&cmd).expect("valid shell line");
        assert!(tokens.contains(&"/Applications/My Podium.app/MacOS/Podium".to_string()));
        assert_eq!(tokens.last().unwrap(), "mcp-bridge");
    }

    #[cfg(windows)]
    #[test]
    fn add_command_quotes_paths_with_spaces() {
        let cmd =
            claude_add_command(&PathBuf::from(r"C:\Program Files\Podium\podium.exe")).unwrap();
        assert!(cmd.contains(r#""C:\Program Files\Podium\podium.exe""#));
        assert!(cmd.ends_with("mcp-bridge"));
    }

    #[test]
    fn auggie_add_command_is_plain_for_simple_paths() {
        let cmd = auggie_add_command(&PathBuf::from("/usr/local/bin/podium")).unwrap();
        assert_eq!(
            cmd,
            "auggie mcp add podium --command /usr/local/bin/podium --args mcp-bridge --replace"
        );
    }

    #[cfg(unix)]
    #[test]
    fn auggie_add_command_quotes_paths_with_spaces() {
        let cmd =
            auggie_add_command(&PathBuf::from("/Applications/My Podium.app/MacOS/Podium")).unwrap();
        let tokens = shlex::split(&cmd).expect("valid shell line");
        assert!(tokens.contains(&"/Applications/My Podium.app/MacOS/Podium".to_string()));
        assert!(tokens.contains(&"mcp-bridge".to_string()));
    }

    #[cfg(windows)]
    #[test]
    fn auggie_add_command_quotes_paths_with_spaces() {
        let cmd =
            auggie_add_command(&PathBuf::from(r"C:\Program Files\Podium\podium.exe")).unwrap();
        assert!(cmd.contains(r#""C:\Program Files\Podium\podium.exe""#));
        assert!(cmd.contains("mcp-bridge"));
    }

    #[test]
    fn clients_registry_lists_all_and_lookup_works() {
        assert_eq!(CLIENTS.len(), 3);
        assert_eq!(client("claude-code").unwrap().display_name, "Claude Code");
        assert_eq!(client("auggie").unwrap().display_name, "Auggie");
        assert_eq!(
            client("auggie").unwrap().check_command(),
            Some("auggie mcp list")
        );
        assert_eq!(client("claude-desktop").unwrap().check_command(), None);
        assert!(client("nope").is_none());
    }

    // The desktop app's config: always a temp dir, never the real file.
    fn desktop_config(contents: Option<&str>) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("claude_desktop_config.json");
        if let Some(contents) = contents {
            std::fs::write(&path, contents).expect("seed config");
        }
        (dir, path)
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).expect("read")).expect("json")
    }

    #[test]
    fn desktop_install_creates_the_config_and_reports_it_installed() {
        let (dir, path) = desktop_config(None);
        let before = claude_desktop_status(Some(&path));
        assert!(before.cli_available && !before.installed);

        claude_desktop_install(Some(&path), Path::new("/Apps/Podium/podium")).expect("install");

        assert_eq!(
            read_json(&path),
            json!({ "mcpServers": { "podium": {
                "command": "/Apps/Podium/podium", "args": ["mcp-bridge"]
            } } })
        );
        assert!(claude_desktop_status(Some(&path)).installed);
        let files = std::fs::read_dir(dir.path()).expect("list").count();
        assert_eq!(files, 1, "no temp file left behind");
    }

    #[test]
    fn desktop_install_keeps_every_other_key_and_replaces_a_stale_entry() {
        let (_dir, path) = desktop_config(Some(
            r#"{ "zeta": [1, 2.50], "mcpServers": {
                "notes": { "command": "notes", "env": { "TOKEN": "fictional" } },
                "podium": { "command": "/old/podium", "args": [], "env": { "A": "b" } }
            }, "alpha": { "nested": null } }"#,
        ));
        claude_desktop_install(Some(&path), Path::new("/new/podium")).expect("install");
        let after = read_json(&path);
        assert_eq!(
            after,
            json!({ "zeta": [1, 2.5], "mcpServers": {
                "notes": { "command": "notes", "env": { "TOKEN": "fictional" } },
                "podium": { "command": "/new/podium", "args": ["mcp-bridge"], "env": { "A": "b" } }
            }, "alpha": { "nested": null } })
        );
        let keys: Vec<&String> = after.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["zeta", "mcpServers", "alpha"], "order kept");
    }

    #[test]
    fn desktop_install_never_touches_a_file_it_cannot_read_as_a_config() {
        for contents in [
            "",
            r#"{ "secret": "fictional-key", }"#,
            r#"["fictional-key"]"#,
            r#"{ "mcpServers": "fictional-key" }"#,
        ] {
            let (_dir, path) = desktop_config(Some(contents));
            let err = claude_desktop_install(Some(&path), Path::new("/new/podium"))
                .expect_err("refused")
                .to_string();
            assert!(!err.contains("fictional"), "contents leaked: {err}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
            assert!(!claude_desktop_status(Some(&path)).installed);
        }
    }

    #[test]
    fn desktop_install_needs_the_app() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("Claude").join("claude_desktop_config.json");
        assert!(!claude_desktop_status(Some(&path)).cli_available);
        assert!(claude_desktop_install(Some(&path), Path::new("/new/podium")).is_err());
        assert!(claude_desktop_install(None, Path::new("/new/podium")).is_err());
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn desktop_install_keeps_permissions_and_a_symlink() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;

        let (dir, real) = desktop_config(Some("{}"));
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
        let app = dir.path().join("Claude");
        std::fs::create_dir(&app).unwrap();
        let link = app.join("claude_desktop_config.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        claude_desktop_install(Some(&link), Path::new("/new/podium")).expect("install");
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(mode(&real), 0o640);
        assert!(claude_desktop_status(Some(&real)).installed);

        let (_dir, fresh) = desktop_config(None);
        claude_desktop_install(Some(&fresh), Path::new("/new/podium")).expect("install");
        assert_eq!(mode(&fresh), 0o600);
    }
}
