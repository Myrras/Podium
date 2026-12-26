# Tauri IPC contract

Commands return `Result<T, IpcError>` where `IpcError = { kind, message }`
(messages are Podium-owned text — never terminal output or secrets). Tauri 2
maps camelCase JS argument keys to the snake_case Rust parameters.

## Projects & workspace

| Command                 | Args                                        | Returns           |
| ----------------------- | ------------------------------------------- | ----------------- |
| `project_open`          | `{ path }` (absolute, from folder picker)   | `ProjectInfo`     |
| `project_close`         | `{ projectId }`                             | –                 |
| `project_list`          | –                                           | `ProjectInfo[]`   |
| `project_config_reload` | `{ projectId }`                             | `ProjectInfo`     |
| `project_rename`        | `{ projectId, name? }` (blank clears)       | `ProjectInfo`     |
| `project_set_color`     | `{ projectId, color? }` (`#rrggbb`, blank clears) | `ProjectInfo` |
| `project_reorder`       | `{ ordered: string[] }` (project ids)       | `ProjectInfo[]`   |
| `project_set_sections`  | `{ projectId, sections: ProjectSections }`  | `ProjectInfo`     |
| `project_just_recipes`  | `{ projectId }`                             | `string[]`        |
| `project_open_in_warp`  | `{ projectId }`                             | –                 |
| `recents_list`          | –                                           | `RecentProject[]` |
| `recents_remove`        | `{ path }`                                  | `RecentProject[]` |
| `workspace_list`        | –                                           | `string[]`        |
| `workspace_remove`      | `{ path }`                                  | `string[]`        |

## Processes

| Command                 | Args                                        | Returns           |
| ----------------------- | ------------------------------------------- | ----------------- |
| `process_add`           | `{ projectId, spec: NewProcess }`           | `ProcessInfo`     |
| `process_remove`        | `{ processId }`                             | –                 |
| `process_list`          | `{ projectId? }`                            | `ProcessInfo[]`   |
| `process_git_branch`    | `{ processId }`                             | `string \| null`  |
| `process_report_waiting` | `{ processId }` (agent showing a prompt)   | –                 |
| `process_report_viewing` | `{ processId? }` (the agent open on screen; omitted = none; in memory only) | – |
| `process_activity`      | –                                           | `Record<ProcessId, OutputActivity>` (`{ quietMs, burstMs, state, waitingFor, stateMs, subagents, shells }` per running process that printed or reported; `state` is `"working" \| "waiting" \| "idle"` or null) |
| `process_rename`        | `{ processId, name }`                       | `ProcessInfo`     |
| `process_start`         | `{ processId }`                             | –                 |
| `process_stop`          | `{ processId }` (a helper too; queued = cancelled) | –          |
| `process_restart`       | `{ processId }`                             | –                 |
| `process_write`         | `{ processId, dataB64 }`                    | –                 |
| `process_resize`        | `{ processId, cols, rows }`                 | –                 |
| `process_attach`        | `{ processId, channel: Channel<TermEvent> }`| –                 |

## Backend & adapters

| Command                 | Args                                        | Returns           |
| ----------------------- | ------------------------------------------- | ----------------- |
| `backend_settings_get`  | –                                           | `BackendSettingsDto` (`{ wslDistro, activeWslDistro, nativeDriveProjects, activeNativeDriveProjects }`, empty distro = native) |
| `backend_settings_set_wsl_distro` | `{ distro? }` (blank = native; must be installed — checked against `wsl.exe -l -q`; applies on restart) | `BackendSettingsDto` |
| `backend_settings_set_native_drive_projects` | `{ enabled }` (WSL mode: run Windows-drive projects natively; applies on restart) | `BackendSettingsDto` |
| `backend_wsl_networking_mode` | – (WSL mode only; the app warns when not `mirrored`) | `string \| null` |
| `adapters_list`         | `{ projectId? }` (probe on that project's backend) | `AdapterInfo[]`   |

## Agents & settings

| Command                 | Args                                        | Returns           |
| ----------------------- | ------------------------------------------- | ----------------- |
| `agent_spawn`           | `{ projectId, adapterId?, name?, prompt?, todoIds?, scratchpadIds?, worktree?, worktreeName?, args? }` | `ProcessInfo` |
| `agent_settings_get`    | –                                           | `AgentSettingsDto` |
| `agent_settings_set_adapter` | `{ adapterId, command?, defaultArgs }` | `AgentSettingsDto` |
| `agent_settings_set_default_adapter` | `{ adapterId? }` (blank clears) | `AgentSettingsDto` |
| `agent_settings_set_merge_mode` | `{ mode }`                       | `AgentSettingsDto` |
| `agent_settings_set_suggest_worktree` | `{ enabled }`             | `AgentSettingsDto` |
| `agent_settings_set_remember_sessions` | `{ enabled }`            | `AgentSettingsDto` |
| `agent_settings_set_remove_exited_after` | `{ minutes }` (0 = never, max 1440) | `AgentSettingsDto` (`removeExitedAfterMinutes`) |

## MCP

| Command                 | Args                                        | Returns           |
| ----------------------- | ------------------------------------------- | ----------------- |
| `mcp_status`            | –                                           | `{ running, url? }` (token-free by design) |
| `mcp_clients_status`    | –                                           | `McpClientInfo[]` |
| `mcp_client_install`    | `{ clientId }`                              | `McpClientInfo[]` |

`McpClientInfo.checkCommand` is `null` for a client without a CLI (the Claude
desktop app); its `installCommand` is the config Podium adds.

## To-dos

| Command                 | Args                                        | Returns           |
| ----------------------- | ------------------------------------------- | ----------------- |
| `todo_list`             | `{ projectId }`                             | `TodoInfo[]`      |
| `todo_list_archived`    | `{ projectId }`                             | `TodoInfo[]`      |
| `todo_set_archived`     | `{ projectId, todoId, archived }`           | `TodoInfo`        |
| `todo_add`              | `{ projectId, text }`                       | `TodoInfo`        |
| `todo_set_done`         | `{ projectId, todoId, done }`               | `TodoInfo`        |
| `todo_update`           | `{ projectId, todoId, text?, description? }`| `TodoInfo`        |
| `todo_comment`          | `{ projectId, todoId, text, author? }`      | `TodoInfo`        |
| `todo_comment_update`   | `{ projectId, todoId, commentId, text }`    | `TodoInfo`        |
| `todo_comment_remove`   | `{ projectId, todoId, commentId }`          | `TodoInfo`        |
| `todo_add_link`         | `{ projectId, todoId, url, label? }`        | `TodoInfo`        |
| `todo_remove_link`      | `{ projectId, todoId, linkId }`             | `TodoInfo`        |
| `todo_remove`           | `{ projectId, todoId }`                     | –                 |
| `todo_unassign`         | `{ projectId, todoId }`                     | `TodoInfo`        |

## Scratchpads

| Command                 | Args                                        | Returns           |
| ----------------------- | ------------------------------------------- | ----------------- |
| `scratchpad_list`       | `{ projectId }`                             | `ScratchpadInfo[]`|
| `scratchpad_list_archived` | `{ projectId }`                          | `ScratchpadInfo[]`|
| `scratchpad_add`        | `{ projectId }`                             | `ScratchpadInfo`  |
| `scratchpad_update_content` | `{ projectId, id, content, expectedUpdatedAt }` | `ScratchpadInfo` |
| `scratchpad_update_title`   | `{ projectId, id, title, expectedUpdatedAt }`   | `ScratchpadInfo` |
| `scratchpad_add_tag`    | `{ projectId, id, tag }`                    | `ScratchpadInfo`  |
| `scratchpad_remove_tag` | `{ projectId, id, tag }`                    | `ScratchpadInfo`  |
| `scratchpad_set_archived` | `{ projectId, id, archived }`             | `ScratchpadInfo`  |
| `scratchpad_remove`     | `{ projectId, id }`                         | –                 |
| `scratchpad_unassign`   | `{ projectId, id }`                         | `ScratchpadInfo`  |

> ⚠️ **Breaking change (Phase 4):** `scratchpad_update_content` and
> `scratchpad_update_title` — plus the matching `Orchestrator` methods
> (`update_scratchpad_content`/`update_scratchpad_title`) and the
> `update_scratchpad` MCP tool — now require `expectedUpdatedAt`
> (`expected_updated_at` for the MCP tool), the scratchpad's current
> `updatedAt` echoed back verbatim. A stale value fails with
> `IpcError.kind === "scratchpadConflict"` over Tauri, or an
> `invalid_params` MCP error whose message starts with `scratchpad
> conflict:`. Any caller written against Phase 1's 4-argument signature
> (frontend, MCP client, or another agent) must be updated to pass the
> timestamp through.

## Git board & issues

| Command                 | Args                                        | Returns           |
| ----------------------- | ------------------------------------------- | ----------------- |
| `issues_board`          | `{ projectId, mine }`                       | `Board`           |
| `issues_board_cached`   | `{ projectId, mine }`                       | `CachedBoard \| null` (`{ board, fetchedAt }`, no network) |
| `issues_board_move`     | `{ projectId, kind: "issue"\|"pr", number, column }` | – (refusals: `issuesMove`; UI follows `board:changed`) |
| `issues_board_unassign` | `{ projectId, kind: "issue"\|"pr", number }` | – (removes the signed-in user from the assignees; refusals: `issuesMove`; UI follows `board:changed`) |
| `issues_settings_get`   | –                                           | `IssuesOverview` (`{ setups, projects }`, never a token) |
| `issues_setup_save`     | `{ id?, name, provider, url, account?, token? }` (token omitted = keep, blank = delete) | `IssuesOverview` |
| `issues_setup_remove`   | `{ id }`                                    | `IssuesOverview`  |
| `issues_project_setup_set` | `{ projectId, setupId? }` (omitted = match by host) | `IssuesOverview` |

## Worktrees

| Command                 | Args                                        | Returns           |
| ----------------------- | ------------------------------------------- | ----------------- |
| `worktree_list`         | `{ projectId }`                             | `WorktreeInfo[]`  |
| `worktree_remove`       | `{ projectId, name, force }`                | `WorktreeInfo[]` (refreshed list) |
| `worktree_open_in_warp` | `{ projectId, name }`                       | –                 |

## Assistant

| Command                 | Args                                        | Returns           |
| ----------------------- | ------------------------------------------- | ----------------- |
| `assistant_subagents_list` | –                                         | `SubagentInfo[]` (oldest first; changes stream as `subagentsChanged`). The [helpers](helpers.md) |
| `rules_list`            | –                                           | `Rules` (`{ rules: Rule[], problem? }`) |
| `rule_add`              | `{ text, project? }`                        | `Rules`           |
| `rule_put`              | `{ rule, at }` (change, or bring a removed one back at `at`) | `Rules` |
| `rule_remove`           | `{ id }`                                    | `Rules`           |
| `assistant_autonomy_get` | –                                          | `AutonomyMode`    |
| `assistant_autonomy_set` | `{ mode }`                                 | `AutonomyMode`    |
| `notices_take`          | –                                           | `string[]` (a file of Podium's own that was unreadable at this start; empty the next time) |
| `assistant_enabled_get` | –                                           | `boolean`         |
| `assistant_enabled_set` | `{ enabled }` (off: nothing comes in by itself and no [routine](routines.md#when) runs by its schedule; agents at work go on. Sends `routines:changed`) | `boolean` |
| `assistant_notifications_get` | –                                       | `boolean`         |
| `assistant_notifications_set` | `{ enabled }`                           | `boolean`         |
| `assistant_polling_get` | –                                           | `AssistantPolling` |
| `assistant_polling_set` | `{ intervalMinutes, scope: { slackChannels, slackPeople, teams } }` (0 = off; list entries `{ id, label?, enabled? }`) | `AssistantPolling` |
| `assistant_colleagues_get` | – | `Colleagues` (`trusted`: `{ source, id, name, conversation, autoAnswer }`; `known`: `{ job, source, id, conversation, name, title }`, who wrote and is not trusted; `onItText`: what they read when an agent starts, empty for nothing) |
| `assistant_colleague_trust` | `{ job }` (the colleague who asked for it) | `Colleagues` |
| `assistant_colleague_auto_answer` | `{ source, id, enabled }` | `Colleagues` |
| `assistant_on_it_text_set` | `{ text }` (at most 3500 characters; empty = nothing goes out) | `Colleagues` |
| `assistant_colleague_remove` | `{ source, id }` | `Colleagues` |

## Jobs

See [Jobs](jobs.md).

| Command                 | Args                                        | Returns           |
| ----------------------- | ------------------------------------------- | ----------------- |
| `jobs_list`             | –                                           | `JobSummary[]` (newest update first) |
| `job_get`               | `{ id }` (unknown id: `jobNotFound`)        | `Job` (with `thread`). `question.terminal` is `true` for a prompt in the agent's terminal: no options, answered there; left out otherwise |
| `job_create`            | `{ text, projectId?, attachments }` (`Attachment[]`, absolute paths; the origin is always `you`) | `JobSummary` |
| `job_send`              | `{ id, text }` (reopens a `ready` or `done` job) | –            |
| `job_answer`            | `{ id, questionId, answer }` (refused unless that is the open question for the user) | – |
| `job_allow_changes`     | `{ id }` (a colleague's job with an agent: it restarts with the rights of the user's own jobs) | – |
| `job_outgoing_send`     | `{ id, outgoingId, text }` (a `draft`, `failed` or `unknown` one of the job's `outgoing`, with the text as the user sees it; how it goes streams as `jobs:changed`) | – |
| `job_outgoing_settle`   | `{ id, outgoingId }` (a `draft` or `failed` one is dropped, an `unknown` one becomes `sent`) | – |
| `job_seen`              | `{ id }` (`ready` becomes `done`)           | –                 |
| `job_reopen`            | `{ id }` (only `ready` or `done`)           | –                 |

`JobSummary.routine` is `{ id, name }` on a run of a routine; on a `ThreadEntry`
it is the routine that a line of Podium's is about. `JobSummary.routineDraft` is
what the agent proposes (below); the job is `needsYou` while it is there.

## Routines

See [Routines](routines.md).

| Command                 | Args                                        | Returns           |
| ----------------------- | ------------------------------------------- | ----------------- |
| `routines_list`         | –                                           | `Routine[]`: `paused` is `true`, and `nextRun` left out, for one that is on while the assistant is off |
| `routine_put`           | `{ id?, fields: RoutineFields, on }` (without an id a new one) | `Routine` |
| `routine_remove`        | `{ id }` (a run that goes on finishes)      | –                 |
| `routine_run`           | `{ id }` (also one that is off; refused while a run goes on or waits for the user) | `JobId` |
| `routine_inventory`     | `{ place, fresh }` (an open project or the office) | `Inventory` |
| `routine_draft_accept`  | `{ jobId, draftId, fields? }` (refused unless that is the job's open draft, or when the routine changed since; `fields` when the user changed them first) | `Routine`, or `null` once removed |
| `routine_draft_dismiss` | `{ jobId, draftId }` (closes the job)       | –                 |

`RoutineDraft` is `{ id, action: create|change|remove|on|off, routine?: { id,
name }, fields?, before?, tools?: InventoryTool[], why? }`: `fields` for `create`
and `change`, `routine` and `before` for all but `create`, `tools` the marks of
its MCP tools as the place had them (not for `remove` and `off`).

## Window

| Command                 | Args                                        | Returns           |
| ----------------------- | ------------------------------------------- | ----------------- |
| `window_confirm_close`  | –                                           | –                 |

`window_confirm_close` is the frontend's answer to the app-quit close guard:
when agents/terminals are still running the quit is intercepted and a warning
modal shown; confirming calls this command, which sets the force-close flag so
the next quit proceeds.

## NewProcess

`NewProcess` is `{ name, command?, cwd?, kind, adapter?, restartPolicy? }`
(`kind` is serde-flattened). `cwd` is **relative to the project root**; the
core rejects absolute paths and traversal out of the root. Terminals default
`command` to an interactive shell (`exec "$SHELL" -i`).

## Terminal streaming

`process_attach` is *snapshot + channel*:
one `{type:"snapshot", seq, dataB64}` (full scrollback; `seq` = first live
chunk after it), then batched `{type:"data", seq, dataB64}` (flushed every
16ms or at 64KiB). The frontend drops any batch whose `seq` is below the
snapshot's (no double-writes) and must **re-attach on `{type:"lagged"}`** —
a partial stream would corrupt the terminal. Payloads are base64 both ways
(`process_write` too) so raw bytes survive the JSON hop.

## Lifecycle events

Lifecycle events are global Tauri events (low-volume only; terminal
output never travels this path).

| Event | Payload |
| ----- | ------- |
| `process:added` / `process:removed` / `process:updated` | `{projectId, processId}` |
| `process:status` | `{projectId, processId, status}` |
| `project:opened` / `project:updated` / `project:closed` / `todo:changed` / `scratchpad:changed` / `worktree:changed` / `board:changed` | `{projectId}` |
| `jobs:changed` | `{jobs: JobSummary[]}` (all of them, newest update first) |
| `jobs:entry` | `{jobId, entry: ThreadEntry}` (follows its `jobs:changed`) |
| `routines:changed` | `{routines: Routine[]}` (all of them; after the `jobs:changed` it follows from) |
| `events:missed` | none; the forwarder fell behind and dropped events. The UI loads its helpers, jobs, open thread and routines again, as it does when the window comes back. Only after this event also the projects, processes, and per open project its to-dos, scratchpads, worktrees and board |
| `assistant:event` | a bare, `type`-tagged `AssistantEvent` ([the assistant](assistant-rules-and-check.md)) |

## Field casing

> ⚠️ **Field casing for the frontend:** everything on the wire is
> **camelCase** — DTO fields (`projectId`, `dataB64`, `configError`, …) and
> the serde tags: `ProcessKind` is tagged by `kind`
> (`service`/`terminal`/`agent {adapter}`), `ProcessStatus` by `state`
> (`notStarted`/`running {pid, since}`/`stopping`/`exited {code, crashed, stopped, …}`),
> `TermEvent` by `type` (`snapshot`/`data`/`lagged`). The one exception:
> `RestartPolicy` values are **kebab-case** (`never`/`on-crash`/`always`) —
> matching `podium.yml`'s `auto_restart` — and so are `MergeMode` and
> `AutonomyMode` (`full`/`confirm-destructive`/`propose-all`), which share the
> settings file with it. Match these exactly in the hand-written types in
> `src/ipc/types.ts`.
