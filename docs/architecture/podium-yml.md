# podium.yml

Optional file at the project root, **strict** (`deny_unknown_fields` — typos
are readable errors). A broken config still opens the project and surfaces via
`ProjectInfo.configError`.

## Format

Keys are snake_case:

```yaml
name: Webshop            # display name (default: folder name)
icon_initials: WS        # sidebar badge, max 2 chars
processes:
  - name: dev-server
    command: pnpm dev    # run via $SHELL -lic
    cwd: web             # relative to the project root
    auto_start: true
    auto_restart: on-crash   # never | on-crash | always
    env: { PORT: "3000" }
agents:
  default_adapter: claude-code
  extra_args: []
  worktree: false        # true: agents start in their own worktree by default
worktrees:
  dir: .podium/worktrees # where worktrees go, relative to the root
  branch_prefix: podium/ # a new worktree's branch is <prefix><name>
  on_create: just up     # run in a new worktree (a terminal under it)
  on_remove: just down   # run in a worktree before it is removed
```

`agents.worktree` is the default for the spawn `worktree` flag (`Option<bool>`
in `Orchestrator::spawn_agent`): `None` — an MCP `spawn_agent` that leaves it
out, or the IPC call — takes it, while the New agent dialog always sends an
explicit value and only uses it to pre-tick its box (`ProjectInfo
.worktreeByDefault`). A respawn (`respawn_agent`) always passes `Some(false)`.

`worktrees` is validated in `project::worktree_layout` into a `WorktreeLayout`
stored on the project handle (and refreshed on reload): `dir` must be relative,
`..`-free and not inside `.git` (a backslash is read as `/`); `branch_prefix` takes
letters, digits, `-`, `_`, `.`, `/` and may be empty. A blank hook is no hook.

## Reload behaviour

Config-defined processes are owned by the file: a reload replaces them
(stopping running ones) but keeps manually added processes. The Processes
"+" button is intentionally absent — services come from `podium.yml`.
