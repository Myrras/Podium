# Routines: what a place has (`inventory.rs`)

What a routine can be given depends on where it runs: a project folder or the
office folder. `Inventories::of(place, fresh)` answers with an `Inventory`:
the CLI's version, the MCP servers with their status and tools, and the skills.
The screen asks it for the tool
picker, and every [run](routines.md#a-run) with `fresh`.

## How it asks

One headless run in that folder, over the same login shell as the
[routine check](assistant-rules-and-check.md#external-sweep) (so a shell
function that picks a config folder counts), with the default setting sources:

```
claude -p --input-format stream-json --output-format stream-json --verbose --no-session-persistence
```

It is asked over the control channel: `initialize` (version, account, slash
commands), then `mcp_status` until no server is `pending`, at most 10 s in all.
A server still pending then keeps that status and has no tools. There is no
prompt, so no model call, and no tool is called.

The CLI and its servers share a process group of their own, killed at the end,
on the time limit and when the call is dropped (`taskkill /T` on Windows). WSL
closes stdin first and gives it 5 s, as the routine check does. An interactive
zsh in such a group stops itself when Podium has a terminal (`just dev`), so
the shell gets `+m`.

An answer is kept a minute per place (`fresh` skips it), one run per place at a
time. An error is Podium's own text.

## What is taken

The answers hold headers and tokens (`config`, `error`) and the account. Only
typed fields are read: a server's name, status and tools (name and marks), a
skill's name and description. Nothing is logged, and a parse error is not
passed on, as it can quote the input.

- Podium's own server is left out: a job gets its tools by itself.
- Built-in slash commands are left out of the skills.
- `name` is `mcp__<server>__<tool>` as the CLI calls it: other characters become
  `_`, and for `claude.ai …` servers runs of `_` are joined (seen on 2.1.358).
- `reads`: marked `readOnly`, or unmarked with a name that reads
  (`gate::name_reads`, the word test of the routine check). Marked destructive
  is a mark too. A tool that runs a query or statement never reads: a name with
  `query`, `sql` or `statement` and either `run`/`execute`/`exec` or no word
  such as `get` or `list`.

## Limits

- Listing runs the folder's hooks and project `.mcp.json` servers, and `-p`
  asks no folder trust. Ask only for a place an agent of the user's starts in,
  and scrub the office folder first ([helpers](helpers.md#shared-workspace)).
- In WSL mode with `nativeDriveProjects`, a Windows-drive project is still
  listed in the distro, though its agents run natively.
- Only Claude Code 2.1.358 has been tried.
