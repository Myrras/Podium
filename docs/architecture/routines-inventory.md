# Routines: what a place has (`inventory.rs`)

What a routine can be given depends on where it runs: a project folder or the
office folder. `Inventories::of(place, ours, fresh)` answers with an `Inventory`:
the CLI's version, the MCP servers with their status and tools, and the skills.
The screen asks it for the tool
picker, and every [run](routines.md#a-run) with `fresh`.

## How it asks

One headless run in that folder, over the same login shell as the
[routine check](assistant-rules-and-check.md#external-sweep) (so a shell
function that picks a config folder counts), with the default setting sources:

```
claude -p --input-format stream-json --output-format stream-json --verbose --no-session-persistence --settings '{"disableAllHooks":true,"disabledMcpjsonServers":[…]}'
```

In the office folder (`ours`) with `--setting-sources user`, as its agents have.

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

## What the user agreed to

Headless the CLI asks nobody anything: it runs the hooks and starts every
`.mcp.json` server of any folder. So, for a project, before that run:

- **Hooks**: none run, also not the user's (`disableAllHooks`). In the routine's
  own run they do.
- **Trust**: a folder that Claude Code does not trust is refused, with what to
  do. Only the CLI knows which config folder counts, so it is asked: `claude
  --plugin-dir <Probe> mcp get plugin:podium-trust:none`. In an untrusted folder
  it says "not trusted", else that the server, which does not exist, failed. It
  runs nothing of the folder. Any other answer is refused too.
- **`.mcp.json` servers**, of the folder and all above it: `claude mcp get <name>`
  tells per server whether the user approved it; it starts only those. The others
  go in `disabledMcpjsonServers`, so they do not start, and are on the list as
  `notApproved` (or `disabled`) without tools. A server of the user's own with the
  same name stays. An approved one gets 5 s to answer (`MCP_TIMEOUT`).
- The run gets the same names in its own settings (`deniedProjectServers`), or the
  CLI would ask about them and nobody would answer.

The file is read only for the names. One that cannot be read refuses the place.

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

- Approved servers do start for a look, and the office folder has to be scrubbed
  first ([helpers](helpers.md#shared-workspace)).
- Claude Code cannot remember trust for the home folder itself, so a project there
  has no routines.
- A user who always runs with permissions bypassed is never asked about project
  servers. They approve one with `enabledMcpjsonServers` in their settings, or by
  starting `claude` once without that.
- In WSL mode with `nativeDriveProjects`, a Windows-drive project is still
  listed in the distro, though its agents run natively.
- Only Claude Code 2.1.358 has been tried.
