//! Podium-managed git worktrees: isolated checkouts under
//! `<project_root>/.podium/worktrees/<name>`, each on its own
//! `podium/<name>` branch, so an agent's changes never touch the user's
//! working tree.
//!
//! Git is invoked directly via `platform::git_command(wsl)` (natively a
//! path resolved once through the login shell, then reused; on the WSL
//! backend the distro's git via `wsl.exe -e git`, with paths translated both
//! ways) rather than re-spawning a login shell on every call —
//! list/create/remove can each fire several git calls, and a login shell per
//! call is slow on heavy shell profiles. Every public function takes the
//! project's backend (`wsl`, decided once at project open — see
//! `platform::wsl_for`) and threads it through, rather than re-deriving it
//! per call. stderr never reaches a `CoreError` message (it can
//! contain repo paths), but is logged via `tracing::warn!` on failure so the
//! real cause is diagnosable.
//! There is no persistence, and `list` has no events (`git worktree list
//! --porcelain` is the source of truth); `create`/`remove` do emit
//! `WorktreesChanged` via the orchestrator.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Serialize;

use crate::error::{CoreError, CoreResult};
use crate::platform::WslBackend;

/// Read-only snapshot of one Podium-managed worktree.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeInfo {
    /// The slugified directory/branch name (unique within the project).
    pub name: String,
    /// Absolute path of the checkout, under `.podium/worktrees/`.
    pub path: PathBuf,
    /// The branch checked out in it (normally `podium/<name>`).
    pub branch: String,
    /// Whether a Podium-managed process is currently running in it. Always
    /// `false` from [`list`]; the orchestrator fills it in.
    pub in_use: bool,
}

/// Longest slug we generate — keeps paths and branch names readable.
const MAX_SLUG_LEN: usize = 40;

/// Run `git -C <root> <args…>` directly (no shell in between — args are
/// passed as argv, so no quoting is needed); `Some(stdout)` on success,
/// `None` on any failure. stderr never reaches an error message (it can
/// contain repo paths), but is logged via `tracing` so the real cause of a
/// failure (e.g. "dubious ownership", git missing, wrong cwd) is visible in
/// the app logs instead of collapsing into a generic error.
fn git(wsl: Option<&WslBackend>, root: &Path, args: &[&str]) -> Option<String> {
    let root_arg = match crate::platform::backend_path_in(wsl, root) {
        Ok(path) => path,
        Err(e) => {
            // WSL-backend mode and a root outside the backend distro.
            tracing::warn!(root = %root.display(), "cannot run git here: {e}");
            return None;
        }
    };
    let mut cmd = crate::platform::git_command(wsl);
    cmd.arg("-C")
        .arg(root_arg)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let output = crate::platform::run_gated(&mut cmd).ok()?;
    if !output.status.success() {
        tracing::warn!(
            root = %root.display(),
            args = ?args,
            stderr = %String::from_utf8_lossy(&output.stderr).trim(),
            "git command failed"
        );
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Settings for one git call that keep the programs of the repository's own
/// config from running: its hooks, `core.fsmonitor` and the filters. They can be
/// files in the checkout, which an agent without a shell may have changed.
/// `None` when it cannot be told which there are.
// shortcut: not the filters of a submodule's own config, ask each submodule for
// those when somebody has them.
fn without_programs(wsl: Option<&WslBackend>, root: &Path) -> Option<Vec<String>> {
    let names = git(wsl, root, &["config", "--list", "--name-only", "-z"])?;
    let names = names
        .split('\0')
        .filter_map(|key| key.strip_prefix("filter."));
    let filters: BTreeSet<&str> = names
        .filter_map(|key| Some(key.rsplit_once('.')?.0))
        .collect();
    let mut args = Vec::new();
    let mut set = |setting: String| args.extend(["-c".to_string(), setting]);
    set("core.hooksPath=/dev/null".to_string());
    set("core.fsmonitor=false".to_string());
    for name in filters {
        // Git would take the first `=` for the end of the key.
        if name.contains('=') {
            tracing::warn!("a git filter with this name cannot be switched off: no git here");
            return None;
        }
        for off in ["clean=", "smudge=", "process=", "required=false"] {
            set(format!("filter.{name}.{off}"));
        }
    }
    Some(args)
}

/// The current branch checked out at `cwd`, or `None` when it is not a git
/// repository or is in a detached HEAD (`rev-parse` yields the literal
/// `HEAD`). Shells out to git — call from a blocking-friendly context.
pub fn current_branch(wsl: Option<&WslBackend>, cwd: &Path) -> Option<String> {
    let branch = git(wsl, cwd, &["rev-parse", "--abbrev-ref", "HEAD"])?
        .trim()
        .to_string();
    if branch.is_empty() || branch == "HEAD" {
        return None;
    }
    Some(branch)
}

/// The checkout a folder is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Checkout {
    pub top: PathBuf,
    /// The repository's own directory, the same for all its worktrees.
    pub repo: PathBuf,
    /// A worktree made next to the main checkout.
    pub linked: bool,
}

/// The checkout `folder` is in, `None` outside a git repository.
pub(crate) fn checkout(wsl: Option<&WslBackend>, folder: &Path) -> Option<Checkout> {
    let out = git(
        wsl,
        folder,
        &[
            "rev-parse",
            "--show-toplevel",
            "--git-common-dir",
            "--git-dir",
        ],
    )?;
    // The last two may be relative to `folder`.
    let mut paths = out.lines().map(|line| {
        let path = folder.join(crate::platform::from_backend_path_in(wsl, line));
        dunce::canonicalize(&path).unwrap_or(path)
    });
    let (top, repo, own) = (paths.next()?, paths.next()?, paths.next()?);
    Some(Checkout {
        top,
        linked: own != repo,
        repo,
    })
}

/// The files changed in `checkout` since `since`, by their path inside the
/// repository; a rename counts as both names. What is not committed, and in a
/// linked worktree also the commits only its own branch has: the main
/// checkout's branch gets the user's and everyone else's. Read-only: takes no
/// lock on the index, and nobody asked for it, so it runs no program of the
/// repository's. `None` when git fails.
pub(crate) fn changed_files(
    wsl: Option<&WslBackend>,
    checkout: &Checkout,
    since: SystemTime,
) -> Option<BTreeSet<String>> {
    let top = checkout.top.as_path();
    let quiet = without_programs(wsl, top)?;
    let git = |args: &[&str]| {
        let quiet = quiet.iter().map(String::as_str);
        git(
            wsl,
            top,
            &quiet.chain(args.iter().copied()).collect::<Vec<_>>(),
        )
    };
    let status = git(&[
        "--no-optional-locks",
        "status",
        "--porcelain",
        "-z",
        "--no-renames",
        "--untracked-files=all",
    ])?;
    let mut files: BTreeSet<String> = status
        .split('\0')
        .filter_map(|entry| entry.get(3..))
        // A repository inside this one.
        .filter(|path| !path.is_empty() && !path.ends_with('/'))
        // Left there before: the user's, or an earlier agent's.
        .filter(|path| touched_since(&top.join(path), since))
        .map(str::to_string)
        .collect();
    if checkout.linked {
        let since = format!(
            "--since={}",
            chrono::DateTime::<chrono::Utc>::from(since).to_rfc3339()
        );
        let mut args = vec![
            "log",
            "--no-show-signature",
            "-z",
            "--format=",
            "--name-only",
            "--no-renames",
            "--no-relative",
            "--no-merges",
            &since,
            "HEAD",
            "--not",
        ];
        let own = current_branch(wsl, top).map(|branch| {
            (
                format!("--exclude={branch}"),
                format!("--exclude=*/{branch}"),
            )
        });
        if let Some((local, _)) = &own {
            args.push(local);
        }
        args.push("--branches");
        if let Some((_, pushed)) = &own {
            args.push(pushed);
        }
        args.push("--remotes");
        let committed = git(&args)?;
        files.extend(
            committed
                .split('\0')
                .map(|path| path.trim_matches('\n'))
                .filter(|path| !path.is_empty())
                .map(str::to_string),
        );
    }
    Some(files)
}

/// Whether the file at `path` changed after `since`; for one that is gone,
/// whether its folder did.
fn touched_since(path: &Path, since: SystemTime) -> bool {
    // A file's time can lag a little behind the clock.
    let since = since - Duration::from_secs(1);
    let Some(meta) = path
        .ancestors()
        .find_map(|at| std::fs::symlink_metadata(at).ok())
    else {
        return false;
    };
    // A rename keeps the time of the contents, not that of the inode.
    #[cfg(unix)]
    let renamed = {
        let secs = std::os::unix::fs::MetadataExt::ctime(&meta);
        u64::try_from(secs).is_ok_and(|s| SystemTime::UNIX_EPOCH + Duration::from_secs(s) >= since)
    };
    #[cfg(not(unix))]
    let renamed = false;
    renamed || meta.modified().is_ok_and(|at| at >= since)
}

/// `root` must be (inside) a git repository; also covers "git not
/// installed", which probes the same way.
fn ensure_git_repo(wsl: Option<&WslBackend>, root: &Path) -> CoreResult<()> {
    if git(wsl, root, &["rev-parse", "--git-dir"]).is_none() {
        return Err(CoreError::NotAGitRepo);
    }
    Ok(())
}

/// Reduce a free-form name to a directory/branch-safe slug: lowercase,
/// `[a-z0-9]` runs joined by single `-`, trimmed, capped at
/// [`MAX_SLUG_LEN`]. An empty result is invalid input.
fn slugify(name: &str) -> CoreResult<String> {
    let mut slug = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(MAX_SLUG_LEN).collect();
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        return Err(CoreError::InvalidInput(
            "worktree name must contain at least one letter or digit".to_string(),
        ));
    }
    Ok(slug)
}

/// The directory Podium worktrees live under.
fn worktrees_dir(root: &Path) -> PathBuf {
    root.join(".podium").join("worktrees")
}

/// Whether a Podium worktree named `name` (as [`create`] would slug it) is
/// already checked out under `root`.
// ponytail: matches the slug only. A worktree `create` de-duplicated to
// `<slug>-2`, or one another agent made under the same slug, is taken as is;
// a restore then merely skips asking for a worktree it may not own.
pub(crate) fn exists(root: &Path, name: &str) -> bool {
    slugify(name).is_ok_and(|slug| worktrees_dir(root).join(slug).is_dir())
}

/// Make git ignore `.podium/` via `.git/info/exclude` (never `.gitignore` —
/// that file belongs to the user). Idempotent: appends only when no
/// `.podium` line is present yet.
fn ensure_excluded(wsl: Option<&WslBackend>, root: &Path) -> CoreResult<()> {
    let common = git(wsl, root, &["rev-parse", "--git-common-dir"])
        .ok_or(CoreError::NotAGitRepo)?
        .trim()
        .to_string();
    let common = crate::platform::from_backend_path_in(wsl, &common);
    let common = if common.is_absolute() {
        common
    } else {
        root.join(common)
    };
    let info_dir = common.join("info");
    let exclude = info_dir.join("exclude");
    let existing = std::fs::read_to_string(&exclude).unwrap_or_default();
    let already = existing
        .lines()
        .map(str::trim)
        .any(|l| l == ".podium/" || l == ".podium");
    if already {
        return Ok(());
    }
    std::fs::create_dir_all(&info_dir)?;
    let mut contents = existing;
    if !contents.is_empty() && !contents.ends_with('\n') {
        contents.push('\n');
    }
    contents.push_str("# Podium-managed worktrees\n.podium/\n");
    std::fs::write(&exclude, contents)?;
    Ok(())
}

/// Whether the checkout at `path` has uncommitted changes (untracked files
/// count as dirty).
fn is_dirty(wsl: Option<&WslBackend>, path: &Path) -> bool {
    git(wsl, path, &["status", "--porcelain"])
        .map(|out| !out.trim().is_empty())
        .unwrap_or(false)
}

/// Create a worktree named after `name` (slugified, de-duplicated with `-2`,
/// `-3`, … when the directory — or a leftover `podium/<name>` branch —
/// already exists) at `.podium/worktrees/<name>`, on a fresh `podium/<name>`
/// branch off HEAD. `quiet` keeps the programs of the repository's config, its
/// hooks among them, from running, so files of Git LFS stay pointers.
pub fn create(
    wsl: Option<&WslBackend>,
    root: &Path,
    name: &str,
    quiet: bool,
) -> CoreResult<WorktreeInfo> {
    // `dunce::canonicalize`, not `std::fs::canonicalize` — see the comment
    // on the equivalent call in `orchestrator::Orchestrator::open_project`.
    // The worktree path built from `root` here becomes the agent's spawn
    // `cwd`, so a `\\?\`-prefixed root would break agent launches on Windows
    // the same way.
    let root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    ensure_git_repo(wsl, &root)?;
    let slug = slugify(name)?;
    let dir = worktrees_dir(&root);
    let mut candidate = slug.clone();
    let mut n = 1usize;
    loop {
        let dir_taken = dir.join(&candidate).exists();
        // A leftover `podium/<name>` branch (checkout removed, branch kept)
        // bumps the name too.
        let branch_taken = git(
            wsl,
            &root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/podium/{candidate}"),
            ],
        )
        .is_some();
        if !dir_taken && !branch_taken {
            break;
        }
        n += 1;
        candidate = format!("{slug}-{n}");
    }
    ensure_excluded(wsl, &root)?;
    let path = dir.join(&candidate);
    std::fs::create_dir_all(&dir)?;
    let path_str = crate::platform::backend_path_in(wsl, &path)?;
    let branch = format!("podium/{candidate}");
    let quiet = match quiet {
        true => without_programs(wsl, &root)
            .ok_or_else(|| CoreError::Git("reading the git config failed".to_string()))?,
        false => Vec::new(),
    };
    let mut args: Vec<&str> = quiet.iter().map(String::as_str).collect();
    args.extend(["worktree", "add", &path_str, "-b", &branch]);
    if git(wsl, &root, &args).is_none() {
        return Err(CoreError::Git(
            "git worktree add failed (does the repository have at least one commit?)".to_string(),
        ));
    }
    Ok(WorktreeInfo {
        name: candidate,
        path,
        branch,
        in_use: false,
    })
}

/// List the Podium-managed worktrees (paths under `.podium/worktrees/`),
/// parsed out of `git worktree list --porcelain`. `in_use` is always
/// `false` here — the orchestrator fills it in from its process table.
pub fn list(wsl: Option<&WslBackend>, root: &Path) -> CoreResult<Vec<WorktreeInfo>> {
    let root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    ensure_git_repo(wsl, &root)?;
    let out = git(wsl, &root, &["worktree", "list", "--porcelain"])
        .ok_or_else(|| CoreError::Git("git worktree list failed".to_string()))?;
    let base = worktrees_dir(&root);
    let mut infos = Vec::new();
    // Porcelain output is blank-line-separated blocks, each starting with
    // `worktree <path>` and carrying `branch refs/heads/<b>` or `detached`.
    for block in out.split("\n\n") {
        let mut path: Option<PathBuf> = None;
        let mut branch: Option<String> = None;
        for line in block.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                path = worktree_path(wsl, p, &base);
            } else if let Some(b) = line.strip_prefix("branch ") {
                branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
            } else if line == "detached" {
                branch = Some("(detached)".to_string());
            }
        }
        let Some(path) = path else { continue };
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        infos.push(WorktreeInfo {
            name,
            path,
            branch: branch.unwrap_or_else(|| "(detached)".to_string()),
            in_use: false,
        });
    }
    infos.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(infos)
}

/// A `worktree <p>` path from `git worktree list --porcelain`, as Podium
/// spells it, if it is a Podium worktree (under `base`). Natively git prints
/// the path Podium uses. In WSL-backend mode it prints the Linux path, so
/// the match is made in that spelling and the result rebuilt under `base` —
/// keeping however the user opened the project (`\\wsl$\…` or
/// `\\wsl.localhost\…`, any casing), which a plain translation back would
/// not.
fn worktree_path(wsl: Option<&WslBackend>, p: &str, base: &Path) -> Option<PathBuf> {
    let Some(wsl) = wsl else {
        let path = PathBuf::from(p);
        return path.starts_with(base).then_some(path);
    };
    let base_linux = crate::platform::wsl_path::to_linux(wsl.distro(), base).ok()?;
    let rel = p.strip_prefix(&base_linux)?.strip_prefix('/')?;
    Some(
        rel.split('/')
            .filter(|s| !s.is_empty())
            .fold(base.to_path_buf(), |acc, s| acc.join(s)),
    )
}

/// Remove the worktree named `name`. A manually deleted directory is pruned
/// and counts as removed; uncommitted changes are refused unless `force`.
/// The `podium/<name>` branch is intentionally kept — commits are never
/// thrown away here.
pub fn remove(wsl: Option<&WslBackend>, root: &Path, name: &str, force: bool) -> CoreResult<()> {
    let root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let entry = list(wsl, &root)?
        .into_iter()
        .find(|w| w.name == name)
        .ok_or(CoreError::WorktreeNotFound)?;
    if !entry.path.exists() {
        // The checkout is already gone; drop git's stale bookkeeping.
        let _ = git(wsl, &root, &["worktree", "prune"]);
        return Ok(());
    }
    if !force && is_dirty(wsl, &entry.path) {
        return Err(CoreError::WorktreeDirty);
    }
    if git(
        wsl,
        &root,
        &[
            "worktree",
            "remove",
            "--force",
            &crate::platform::backend_path_in(wsl, &entry.path)?,
        ],
    )
    .is_none()
    {
        return Err(CoreError::Git("git worktree remove failed".to_string()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_paths_from_wsl_git_keep_the_projects_spelling() {
        let wsl = crate::platform::WslBackend::for_tests("Ubuntu");
        let base = Path::new(r"\\wsl$\ubuntu\home\me\app\.podium\worktrees");
        assert_eq!(
            worktree_path(Some(&wsl), "/home/me/app/.podium/worktrees/fix-login", base),
            Some(base.join("fix-login"))
        );
        // The main checkout and anything outside `.podium/worktrees` are not ours.
        assert_eq!(worktree_path(Some(&wsl), "/home/me/app", base), None);
        assert_eq!(
            worktree_path(Some(&wsl), "/home/me/app/.podium/worktrees-other/x", base),
            None
        );
    }

    #[test]
    fn worktree_paths_natively_are_gits_own() {
        let base = std::env::temp_dir().join(".podium").join("worktrees");
        let inside = base.join("fix-login");
        assert_eq!(
            worktree_path(None, &inside.to_string_lossy(), &base),
            Some(inside)
        );
        assert_eq!(
            worktree_path(None, &std::env::temp_dir().to_string_lossy(), &base),
            None
        );
    }

    /// A throwaway git repo with one commit, identity pinned so commits
    /// work on machines without global git config.
    fn init_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        run(dir.path(), &["init", "-b", "main"]);
        run(dir.path(), &["config", "user.name", "Test"]);
        run(dir.path(), &["config", "user.email", "test@example.com"]);
        std::fs::write(dir.path().join("README.md"), "sample\n").unwrap();
        run(dir.path(), &["add", "."]);
        run(dir.path(), &["commit", "-m", "initial"]);
        dir
    }

    fn run(root: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }

    fn git_stdout(root: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    // A `\\?\`-prefixed worktree path breaks agent spawn on Windows the same
    // way a verbatim project root does (see the comment on `create`'s
    // `dunce::canonicalize` call) — the path here becomes the agent's `cwd`.
    #[test]
    #[cfg(windows)]
    fn create_worktree_path_has_no_verbatim_prefix_on_windows() {
        let repo = init_repo();
        let wt = create(None, repo.path(), "Fix Login", false).expect("create");
        assert!(
            !wt.path.to_string_lossy().starts_with(r"\\?\"),
            "worktree path must not be a verbatim path: {:?}",
            wt.path
        );
    }

    #[test]
    fn slugify_normalizes_names() {
        assert_eq!(slugify("Fix Login Bug").unwrap(), "fix-login-bug");
        assert_eq!(slugify("  weird__Name!! ").unwrap(), "weird-name");
        assert_eq!(slugify("émigré café").unwrap(), "migr-caf");
        let long = "x".repeat(80);
        assert_eq!(slugify(&long).unwrap().len(), MAX_SLUG_LEN);
        assert!(slugify("!!!").is_err());
        assert!(slugify("").is_err());
    }

    #[test]
    fn create_makes_worktree_branch_and_exclude() {
        let repo = init_repo();
        let wt = create(None, repo.path(), "Fix Login", false).expect("create");
        assert_eq!(wt.name, "fix-login");
        assert_eq!(wt.branch, "podium/fix-login");
        assert!(wt.path.is_dir());
        assert!(wt.path.ends_with(".podium/worktrees/fix-login"));
        // Branch exists.
        let branches = git_stdout(repo.path(), &["branch", "--list", "podium/fix-login"]);
        assert!(branches.contains("podium/fix-login"));
        // `.podium/` is excluded via info/exclude, and `.gitignore` untouched.
        let root = std::fs::canonicalize(repo.path()).unwrap();
        let exclude = std::fs::read_to_string(root.join(".git/info/exclude")).unwrap();
        assert!(exclude.lines().any(|l| l.trim() == ".podium/"));
        assert!(!root.join(".gitignore").exists());
        let status = git_stdout(repo.path(), &["status", "--porcelain"]);
        assert!(status.trim().is_empty(), "worktree dir must be ignored");
    }

    #[test]
    fn exclude_append_is_idempotent() {
        let repo = init_repo();
        create(None, repo.path(), "one", false).unwrap();
        create(None, repo.path(), "two", false).unwrap();
        let root = std::fs::canonicalize(repo.path()).unwrap();
        let exclude = std::fs::read_to_string(root.join(".git/info/exclude")).unwrap();
        let hits = exclude.lines().filter(|l| l.trim() == ".podium/").count();
        assert_eq!(hits, 1);
    }

    #[test]
    fn create_dedupes_against_dir_and_leftover_branch() {
        let repo = init_repo();
        let first = create(None, repo.path(), "task", false).unwrap();
        assert_eq!(first.name, "task");
        let second = create(None, repo.path(), "task", false).unwrap();
        assert_eq!(second.name, "task-2");
        // Remove task-2's checkout; its branch stays → next create skips it.
        remove(None, repo.path(), "task-2", false).unwrap();
        let third = create(None, repo.path(), "task", false).unwrap();
        assert_eq!(third.name, "task-3");
    }

    #[test]
    fn list_only_reports_podium_worktrees() {
        let repo = init_repo();
        create(None, repo.path(), "mine", false).unwrap();
        // A non-Podium worktree elsewhere must not show up.
        let other = tempfile::tempdir().unwrap();
        run(
            repo.path(),
            &[
                "worktree",
                "add",
                other.path().join("elsewhere").to_str().unwrap(),
                "-b",
                "not-podium",
            ],
        );
        let listed = list(None, repo.path()).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "mine");
        assert_eq!(listed[0].branch, "podium/mine");
        assert!(!listed[0].in_use);
    }

    #[test]
    fn remove_refuses_dirty_unless_forced() {
        let repo = init_repo();
        let wt = create(None, repo.path(), "dirty", false).unwrap();
        // An untracked file counts as dirty.
        std::fs::write(wt.path.join("scratch.txt"), "wip\n").unwrap();
        assert!(matches!(
            remove(None, repo.path(), "dirty", false),
            Err(CoreError::WorktreeDirty)
        ));
        remove(None, repo.path(), "dirty", true).unwrap();
        assert!(!wt.path.exists());
        // The branch survives removal.
        let branches = git_stdout(repo.path(), &["branch", "--list", "podium/dirty"]);
        assert!(branches.contains("podium/dirty"));
    }

    #[test]
    fn remove_clean_worktree_and_missing_name() {
        let repo = init_repo();
        create(None, repo.path(), "clean", false).unwrap();
        remove(None, repo.path(), "clean", false).unwrap();
        assert!(list(None, repo.path()).unwrap().is_empty());
        assert!(matches!(
            remove(None, repo.path(), "clean", false),
            Err(CoreError::WorktreeNotFound)
        ));
    }

    #[test]
    fn remove_prunes_a_manually_deleted_checkout() {
        let repo = init_repo();
        let wt = create(None, repo.path(), "gone", false).unwrap();
        std::fs::remove_dir_all(&wt.path).unwrap();
        remove(None, repo.path(), "gone", false).unwrap();
        assert!(list(None, repo.path()).unwrap().is_empty());
    }

    #[test]
    fn current_branch_reports_head_and_worktree_branches() {
        let repo = init_repo();
        assert_eq!(current_branch(None, repo.path()).as_deref(), Some("main"));
        let wt = create(None, repo.path(), "feature", false).unwrap();
        assert_eq!(
            current_branch(None, &wt.path).as_deref(),
            Some("podium/feature")
        );
        // A non-git dir has no branch.
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(current_branch(None, plain.path()), None);
    }

    #[test]
    fn a_change_from_before_is_not_reported() {
        let repo = init_repo();
        let here = checkout(None, repo.path()).unwrap();
        std::fs::write(repo.path().join("README.md"), "draft\n").unwrap();
        std::fs::write(repo.path().join("new.txt"), "draft\n").unwrap();
        let changed = |since| changed_files(None, &here, since).unwrap();
        let now = SystemTime::now();
        assert_eq!(changed(now).len(), 2);
        assert!(changed(now + Duration::from_secs(60)).is_empty());
    }

    /// An agent that edits files can have written every one of these.
    #[cfg(unix)]
    #[test]
    fn a_quiet_call_runs_no_program_of_the_repository() {
        let repo = init_repo();
        let root = dunce::canonicalize(repo.path()).unwrap();
        let ran = root.join(".git/ran");
        let program = |file: &str| {
            let script = format!("#!/bin/sh\necho {file} >> '{}'\nexec cat\n", ran.display());
            std::fs::create_dir_all(root.join("tools")).unwrap();
            crate::test_exe::write_exe(&root.join("tools").join(file), &script);
        };
        for file in [
            "clean",
            "smudge",
            "process",
            "fsmonitor",
            "post-checkout",
            "post-index-change",
            "reference-transaction",
        ] {
            program(file);
        }
        std::fs::write(root.join("a.txt"), "a\n").unwrap();
        std::fs::write(root.join("b.csv"), "b\n").unwrap();
        run(&root, &["add", "."]);
        run(&root, &["commit", "-qm", "tools"]);
        std::fs::write(
            root.join(".gitattributes"),
            "*.txt filter=sample.x\n*.csv filter=long\n",
        )
        .unwrap();
        run(&root, &["add", "."]);
        run(&root, &["commit", "-qm", "attributes"]);
        let at = |file: &str| root.join("tools").join(file).display().to_string();
        for (key, value) in [
            ("core.hooksPath", "tools"),
            ("core.fsmonitor", &at("fsmonitor")),
            ("filter.sample.x.clean", &at("clean")),
            ("filter.sample.x.smudge", &at("smudge")),
            ("filter.sample.x.required", "true"),
            ("filter.long.process", &at("process")),
            ("filter.long.required", "true"),
        ] {
            run(&root, &["config", key, value]);
        }
        std::fs::write(root.join("a.txt"), "other\n").unwrap();
        std::fs::write(root.join("b.csv"), "other\n").unwrap();
        let what_ran = || {
            let said = std::fs::read_to_string(&ran).unwrap_or_default();
            let _ = std::fs::remove_file(&ran);
            said
        };
        what_ran();

        let made = create(None, &root, "quiet", true).unwrap();
        assert_eq!(what_ran(), "");
        assert_eq!(
            std::fs::read_to_string(made.path.join("a.txt")).unwrap(),
            "a\n"
        );
        let here = checkout(None, &root).unwrap();
        let since = SystemTime::now() - Duration::from_secs(60);
        let changed = changed_files(None, &here, since).unwrap();
        assert!(changed.contains("a.txt") && changed.contains("b.csv"));
        assert_eq!(what_ran(), "");

        // The user's own keep running for everyone else.
        run(&root, &["config", "--unset", "filter.long.process"]);
        run(&root, &["config", "--unset", "filter.long.required"]);
        create(None, &root, "ordinary", false).unwrap();
        let ordinary = what_ran();
        for file in ["post-checkout", "smudge"] {
            assert!(ordinary.contains(file), "{ordinary}");
        }

        run(&root, &["config", "filter.a=b.clean", "./tools/clean"]);
        assert!(create(None, &root, "odd", true).is_err());
    }

    #[test]
    fn non_git_dir_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            create(None, dir.path(), "x", false),
            Err(CoreError::NotAGitRepo)
        ));
        assert!(matches!(
            list(None, dir.path()),
            Err(CoreError::NotAGitRepo)
        ));
    }
}
