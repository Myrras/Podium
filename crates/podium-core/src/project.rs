//! Load and validate `podium.yml` into ready-to-run process specs.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use crate::config::{AgentsConfig, PodiumConfig, WorktreesConfig};
use crate::error::{CoreError, CoreResult};
use crate::process::{ProcessKind, ProcessSpec};
use crate::worktree::WorktreeLayout;

/// File name of the optional per-project configuration.
pub const CONFIG_FILE_NAME: &str = "podium.yml";

/// The pre-`dunce` canonical form of `path` (what `std::fs::canonicalize`
/// alone produces), if it differs from `dunce::canonicalize`'s simplified
/// form. On Windows this is the old `\\?\`-prefixed identity that
/// per-project state (to-dos, scratchpads, the workspace/recents lists) was
/// keyed under before the switch to `dunce` (see
/// `Orchestrator::open_project`) — callers use it to migrate that state onto
/// the new key. Always `None` on non-Windows platforms, where the two forms
/// are identical, and when canonicalization fails.
pub fn legacy_canonical_root(path: &Path) -> Option<PathBuf> {
    let legacy = std::fs::canonicalize(path).ok()?;
    let current = dunce::canonicalize(path).ok()?;
    (legacy != current).then_some(legacy)
}

/// Which optional sidebar sections a project shows. Purely presentational:
/// hiding a section never touches its data or processes, and MCP access is
/// unaffected. Missing fields (partial or legacy JSON) fall back to the
/// defaults: everything on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectSections {
    pub todos: bool,
    pub terminals: bool,
    pub worktrees: bool,
    pub scratchpads: bool,
    pub issues: bool,
}

impl Default for ProjectSections {
    fn default() -> Self {
        Self {
            todos: true,
            terminals: true,
            worktrees: true,
            scratchpads: true,
            issues: true,
        }
    }
}

/// Effective, validated project configuration.
#[derive(Debug, Clone)]
pub struct ProjectConfig {
    /// Display name (yml `name`, or the folder name).
    pub name: String,
    /// Badge initials (yml value truncated to 2 chars uppercase, or derived).
    pub icon_initials: String,
    pub processes: Vec<ConfiguredProcess>,
    pub agents: AgentsConfig,
    /// Where worktrees live and how their branches are named.
    pub worktrees: WorktreeLayout,
}

/// A config-defined process, resolved into a launchable spec.
#[derive(Debug, Clone)]
pub struct ConfiguredProcess {
    pub spec: ProcessSpec,
    pub auto_start: bool,
}

/// Load `root/podium.yml`. A missing file is `Ok(None)` — a plain folder is
/// a valid project. Parse and validation failures are `CoreError::Config`
/// with a readable message (parse errors include line/column).
pub fn load_project_config(root: &Path) -> CoreResult<Option<ProjectConfig>> {
    let path = root.join(CONFIG_FILE_NAME);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let config: PodiumConfig =
        serde_yaml_ng::from_str(&raw).map_err(|e| CoreError::Config(format!("podium.yml: {e}")))?;

    let name = config
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| folder_name(root));
    let icon_initials = match config
        .icon_initials
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(s) => s.chars().take(2).collect::<String>().to_uppercase(),
        None => derive_icon_initials(&name),
    };

    let mut seen = HashSet::new();
    let mut processes = Vec::with_capacity(config.processes.len());
    for p in config.processes {
        if p.name.trim().is_empty() {
            return Err(CoreError::Config(
                "podium.yml: process name must not be empty".to_string(),
            ));
        }
        if !seen.insert(p.name.clone()) {
            return Err(CoreError::Config(format!(
                "podium.yml: duplicate process name '{}'",
                p.name
            )));
        }
        if p.command.trim().is_empty() {
            return Err(CoreError::Config(format!(
                "podium.yml: process '{}': command must not be empty",
                p.name
            )));
        }
        let cwd = resolve_cwd(root, p.cwd.as_deref())
            .map_err(|e| CoreError::Config(format!("podium.yml: process '{}': {e}", p.name)))?;
        processes.push(ConfiguredProcess {
            spec: ProcessSpec {
                name: p.name,
                command: p.command,
                cwd,
                env: p.env.into_iter().collect(),
                kind: ProcessKind::Service,
                restart_policy: p.auto_restart,
                color: None,
            },
            auto_start: p.auto_start,
        });
    }

    Ok(Some(ProjectConfig {
        name,
        icon_initials,
        processes,
        agents: config.agents,
        worktrees: worktree_layout(config.worktrees)?,
    }))
}

/// Validate `podium.yml`'s `worktrees` block into a [`WorktreeLayout`]; an
/// unset key keeps Podium's default. `dir` must stay inside the project (no
/// absolute path, no `..`) and may not point into `.git`; `branch_prefix` is
/// limited to characters git takes in a ref without fuss.
fn worktree_layout(cfg: WorktreesConfig) -> CoreResult<WorktreeLayout> {
    let mut layout = WorktreeLayout::default();
    if let Some(dir) = cfg.dir {
        // Accept `\` from Windows users, keep `/` as the one spelling.
        let dir = dir.trim().replace('\\', "/");
        let dir = dir.trim_end_matches('/');
        let bad = |why: &str| CoreError::Config(format!("podium.yml: worktrees.dir {why}"));
        if dir.is_empty() {
            return Err(bad("must not be empty"));
        }
        let path = Path::new(dir);
        if dir.starts_with('/') || path.is_absolute() || path.has_root() {
            return Err(bad("must be relative to the project root"));
        }
        let parts: Vec<&str> = dir
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .collect();
        if parts.is_empty() {
            return Err(bad("must name a directory below the project root"));
        }
        if parts.iter().any(|s| *s == ".." || s.contains(':')) {
            return Err(bad("may not escape the project root"));
        }
        if parts[0] == ".git" {
            return Err(bad("may not be inside .git"));
        }
        layout.dir = parts.join("/");
    }
    if let Some(prefix) = cfg.branch_prefix {
        let prefix = prefix.trim();
        let ok = prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
            && !prefix.starts_with(['/', '-', '.'])
            && !prefix.contains("..")
            && !prefix.contains("//");
        if !ok {
            return Err(CoreError::Config(format!(
                "podium.yml: worktrees.branch_prefix '{prefix}' is not a usable branch prefix \
                 (letters, digits, '-', '_', '.', '/'; e.g. 'issue/')"
            )));
        }
        layout.branch_prefix = prefix.to_string();
    }
    // A blank hook is no hook.
    let hook = |c: Option<String>| c.map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
    layout.on_create = hook(cfg.on_create);
    layout.on_remove = hook(cfg.on_remove);
    Ok(layout)
}

/// Resolve `cwd` against the project root, rejecting absolute paths and any
/// traversal (`..`) so a process can never be spawned outside its project.
pub fn resolve_cwd(root: &Path, cwd: Option<&str>) -> CoreResult<PathBuf> {
    let Some(rel) = cwd.filter(|s| !s.is_empty()) else {
        return Ok(root.to_path_buf());
    };
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return Err(CoreError::InvalidInput(
            "cwd must be relative to the project root".to_string(),
        ));
    }
    if !rel_path
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(CoreError::InvalidInput(
            "cwd may not escape the project root".to_string(),
        ));
    }
    let full = root.join(rel_path);
    if !full.is_dir() {
        return Err(CoreError::InvalidInput(format!(
            "cwd is not a directory: {rel}"
        )));
    }
    Ok(full)
}

/// Display name of a project folder.
pub fn folder_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.display().to_string())
}

/// Badge initials derived from a name: first letters of the first two words,
/// or the first two chars of a single word, uppercased.
pub fn derive_icon_initials(name: &str) -> String {
    let mut words = name.split_whitespace();
    let initials: String = match (words.next(), words.next()) {
        (Some(a), Some(b)) => a.chars().take(1).chain(b.chars().take(1)).collect(),
        (Some(a), None) => a.chars().take(2).collect(),
        (None, _) => String::new(),
    };
    if initials.is_empty() {
        "?".to_string()
    } else {
        initials.to_uppercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::RestartPolicy;

    #[test]
    fn sections_default_and_partial_json() {
        let d = ProjectSections::default();
        assert!(d.todos && d.terminals && d.worktrees && d.scratchpads && d.issues);
        let empty: ProjectSections = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, d);
        let partial: ProjectSections =
            serde_json::from_str(r#"{"scratchpads":false,"issues":false}"#).unwrap();
        assert!(!partial.scratchpads && !partial.issues && partial.todos);
    }

    fn write_config(dir: &Path, yml: &str) {
        std::fs::write(dir.join(CONFIG_FILE_NAME), yml).unwrap();
    }

    #[test]
    fn worktree_layout_defaults_and_overrides() {
        let dir = tempfile::tempdir().unwrap();
        write_config(dir.path(), "name: X\n");
        let cfg = load_project_config(dir.path()).unwrap().unwrap();
        assert_eq!(cfg.worktrees, WorktreeLayout::default());

        write_config(
            dir.path(),
            "worktrees:\n  dir: ./.worktrees/\n  branch_prefix: issue/\n",
        );
        let cfg = load_project_config(dir.path()).unwrap().unwrap();
        assert_eq!(cfg.worktrees.dir, ".worktrees");
        assert_eq!(cfg.worktrees.branch_prefix, "issue/");

        // Windows separators are normalised; an empty prefix is allowed.
        write_config(
            dir.path(),
            "worktrees:\n  dir: 'tmp\\wt'\n  branch_prefix: ''\n",
        );
        let cfg = load_project_config(dir.path()).unwrap().unwrap();
        assert_eq!(cfg.worktrees.dir, "tmp/wt");
        assert_eq!(cfg.worktrees.branch_prefix, "");

        write_config(
            dir.path(),
            "worktrees:\n  on_create: ' just up '\n  on_remove: '  '\n",
        );
        let cfg = load_project_config(dir.path()).unwrap().unwrap();
        assert_eq!(cfg.worktrees.on_create.as_deref(), Some("just up"));
        assert_eq!(cfg.worktrees.on_remove, None, "a blank hook is no hook");
    }

    #[test]
    fn worktree_layout_rejects_unsafe_values() {
        let dir = tempfile::tempdir().unwrap();
        for yml in [
            "worktrees:\n  dir: /abs\n",
            "worktrees:\n  dir: ../outside\n",
            "worktrees:\n  dir: a/../../b\n",
            "worktrees:\n  dir: .git/wt\n",
            "worktrees:\n  dir: '.'\n",
            "worktrees:\n  dir: ''\n",
            "worktrees:\n  dir: 'C:/wt'\n",
            "worktrees:\n  branch_prefix: 'has space/'\n",
            "worktrees:\n  branch_prefix: '../x'\n",
            "worktrees:\n  branch_prefix: '-x'\n",
            "worktrees:\n  unknown: 1\n",
        ] {
            write_config(dir.path(), yml);
            assert!(
                matches!(load_project_config(dir.path()), Err(CoreError::Config(_))),
                "should reject: {yml}"
            );
        }
    }

    #[test]
    fn missing_file_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_project_config(dir.path()).unwrap().is_none());
    }

    #[test]
    fn defaults_fill_in_name_and_initials() {
        let dir = tempfile::tempdir().unwrap();
        write_config(
            dir.path(),
            "processes:\n  - name: web\n    command: pnpm dev\n",
        );
        let cfg = load_project_config(dir.path()).unwrap().unwrap();
        assert_eq!(cfg.name, folder_name(dir.path()));
        assert_eq!(cfg.icon_initials, derive_icon_initials(&cfg.name));
        let p = &cfg.processes[0];
        assert_eq!(p.spec.cwd, dir.path());
        assert_eq!(p.spec.kind, ProcessKind::Service);
        assert_eq!(p.spec.restart_policy, RestartPolicy::Never);
        assert!(!p.auto_start);
    }

    #[test]
    fn explicit_name_and_initials_win() {
        let dir = tempfile::tempdir().unwrap();
        write_config(dir.path(), "name: Webshop\nicon_initials: wxyz\n");
        let cfg = load_project_config(dir.path()).unwrap().unwrap();
        assert_eq!(cfg.name, "Webshop");
        assert_eq!(cfg.icon_initials, "WX", "truncated to 2 chars, uppercased");
    }

    #[test]
    fn parse_error_is_config_error_with_location() {
        let dir = tempfile::tempdir().unwrap();
        write_config(dir.path(), "name: [unclosed\n");
        let err = load_project_config(dir.path()).unwrap_err();
        assert!(matches!(err, CoreError::Config(_)), "got {err:?}");
        assert!(err.to_string().contains("podium.yml"));
    }

    #[test]
    fn unknown_field_is_config_error() {
        let dir = tempfile::tempdir().unwrap();
        write_config(dir.path(), "naem: Webshop\n");
        let err = load_project_config(dir.path()).unwrap_err();
        assert!(matches!(err, CoreError::Config(_)));
        assert!(err.to_string().contains("naem"));
    }

    #[test]
    fn traversal_cwd_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        write_config(
            dir.path(),
            "processes:\n  - name: web\n    command: x\n    cwd: ../outside\n",
        );
        let err = load_project_config(dir.path()).unwrap_err();
        assert!(matches!(err, CoreError::Config(_)));
        assert!(err.to_string().contains("escape"));
    }

    #[test]
    fn absolute_cwd_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        // `/tmp` has no drive on Windows, so it isn't absolute there (it is
        // still refused, but as escaping the project root).
        let absolute = if cfg!(windows) { r"C:\tmp" } else { "/tmp" };
        write_config(
            dir.path(),
            &format!("processes:\n  - name: web\n    command: x\n    cwd: {absolute}\n"),
        );
        let err = load_project_config(dir.path()).unwrap_err();
        assert!(err.to_string().contains("relative"));
    }

    #[test]
    fn relative_cwd_resolves_under_root() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("apps/web")).unwrap();
        write_config(
            dir.path(),
            "processes:\n  - name: web\n    command: x\n    cwd: apps/web\n",
        );
        let cfg = load_project_config(dir.path()).unwrap().unwrap();
        assert_eq!(cfg.processes[0].spec.cwd, dir.path().join("apps/web"));
    }

    #[test]
    fn duplicate_process_names_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        write_config(
            dir.path(),
            "processes:\n  - name: web\n    command: a\n  - name: web\n    command: b\n",
        );
        let err = load_project_config(dir.path()).unwrap_err();
        assert!(matches!(err, CoreError::Config(_)));
        assert!(err.to_string().contains("duplicate"));
    }

    #[test]
    fn env_map_becomes_spec_env_pairs() {
        let dir = tempfile::tempdir().unwrap();
        write_config(
            dir.path(),
            "processes:\n  - name: web\n    command: x\n    env: { PORT: \"3000\", HOST: localhost }\n",
        );
        let cfg = load_project_config(dir.path()).unwrap().unwrap();
        // BTreeMap keeps keys sorted deterministically.
        assert_eq!(
            cfg.processes[0].spec.env,
            vec![
                ("HOST".to_string(), "localhost".to_string()),
                ("PORT".to_string(), "3000".to_string()),
            ]
        );
    }

    #[test]
    fn icon_initials_derivation() {
        assert_eq!(derive_icon_initials("Webshop"), "WE");
        assert_eq!(derive_icon_initials("My Webshop"), "MW");
        assert_eq!(derive_icon_initials("a b c"), "AB");
        assert_eq!(derive_icon_initials("x"), "X");
        assert_eq!(derive_icon_initials("  "), "?");
    }
}
