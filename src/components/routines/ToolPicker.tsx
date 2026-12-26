/**
 * Which tools a routine gets: what is chosen on top, always in view, then per
 * server what only reads apart from what can change or send, then what Claude
 * Code has itself.
 */

import { useState } from "react";

import type {
  InventoryServer,
  InventoryTool,
  RoutineTools,
} from "../../ipc/routines";
import {
  FILES,
  runsQuery,
  sends,
  NO_ASKING,
  SHELL_WARNING,
  splitTools,
  toolParts,
  toolPrefix,
  toolsOf,
} from "../../lib/routines";
import { CaretIcon, CloseIcon } from "../icons";
import settings from "../SettingsModal.module.css";
import type { useInventory } from "./useInventory";
import styles from "./Routines.module.css";

const STATUS: Record<InventoryServer["status"], string> = {
  connected: "",
  pending: "Still connecting",
  failed: "Down",
  needsAuth: "Needs you to sign in",
  disabled: "Switched off",
  notApproved: "Not approved in Claude Code yet",
};

interface Props {
  tools: RoutineTools;
  onChange: (tools: RoutineTools) => void;
  from: ReturnType<typeof useInventory>;
  /** The name of the place `from` is of. */
  place: string;
}

export function ToolPicker({ tools, onChange, from, place }: Props) {
  const { inventory, error, busy, closed, ask } = from;
  const [query, setQuery] = useState("");
  const known = toolsOf(inventory);
  const gone = known ? splitTools(tools, known).unknown : [];
  const wanted = query.trim().toLowerCase();
  const servers = (inventory?.servers ?? []).filter(
    (s) => !wanted || matching(s, wanted).length > 0,
  );

  const setMcp = (mcp: string[]) => onChange({ ...tools, mcp });

  return (
    <fieldset className={styles.picker}>
      <legend className={styles.label}>Tools</legend>
      <div className={styles.chosen}>
        <Chosen tools={tools} known={known} gone={gone} onChange={onChange} />
      </div>
      {sends(tools, known) && <p className={styles.help}>{NO_ASKING}</p>}
      {gone.length > 0 && (
        <div className={settings.confirmBox} role="status">
          <p className={styles.plain}>
            Not in {place} now:{" "}
            {gone.map((name) => whyGone(name, inventory!.servers)).join(", ")}.
            Still chosen.
          </p>
          <button
            type="button"
            onClick={() =>
              setMcp(tools.mcp.filter((name) => !gone.includes(name)))
            }
          >
            Take {gone.length === 1 ? "it" : "them"} away
          </button>
        </div>
      )}

      <div className={styles.search}>
        <input
          type="search"
          aria-label="Search tools"
          placeholder="Search tools"
          value={query}
          disabled={!inventory}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            // Not a save.
            if (e.key === "Enter") e.preventDefault();
            if (e.key !== "Escape" || !query) return;
            e.stopPropagation(); // clears the search, keeps the form
            setQuery("");
          }}
        />
        <button
          type="button"
          disabled={closed}
          aria-disabled={busy}
          onClick={() => {
            if (!busy) ask(true);
          }}
        >
          Ask again
        </button>
      </div>
      {closed && (
        <p className={styles.help}>
          Open the project {place} to see its tools. What is chosen stays.
        </p>
      )}
      <p className={styles.help} role="status">
        {busy && (
          <>
            <span className="spinner" aria-hidden="true" /> Asking {place} which
            tools it has. This can take 10 seconds.
          </>
        )}
      </p>
      {error && (
        <p className={settings.confirmBox} role="alert">
          Could not get the tools of {place}: {error}
        </p>
      )}
      {inventory && servers.length === 0 && (
        <p className={styles.help}>
          {wanted ? "No tool matches." : `${place} has no servers with tools.`}
        </p>
      )}
      {servers.length > 0 && (
        <ul className={styles.servers} aria-label="Servers">
          {servers.map((s) => (
            <li key={s.name}>
              <Server
                server={s}
                wanted={wanted}
                chosen={tools.mcp}
                onChange={setMcp}
              />
            </li>
          ))}
        </ul>
      )}

      <div className={styles.builtIn}>
        <label className={styles.field}>
          Files
          <select
            value={tools.files}
            onChange={(e) =>
              onChange({
                ...tools,
                files: e.target.value as RoutineTools["files"],
              })
            }
          >
            {Object.entries(FILES).map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </label>
        <Check
          checked={tools.subagents}
          onChange={(subagents) => onChange({ ...tools, subagents })}
          label="Sub-agents"
          help="It may start others with the same tools, to check a text first for example."
        />
        <Check
          checked={tools.shell}
          onChange={(shell) => onChange({ ...tools, shell })}
          label="Shell"
          help={SHELL_WARNING}
        />
      </div>
    </fieldset>
  );
}

function matching(server: InventoryServer, wanted: string): InventoryTool[] {
  if (server.name.toLowerCase().includes(wanted)) return server.tools;
  return server.tools.filter((t) => t.label.toLowerCase().includes(wanted));
}

/** The tool, and what is wrong with its server when that is why. */
function whyGone(name: string, servers: InventoryServer[]): string {
  const server = servers.find((s) => name.startsWith(toolPrefix(s.name)));
  const status = server && STATUS[server.status];
  const { label } = toolParts(name);
  return status ? `${label} (${server.name}: ${status.toLowerCase()})` : label;
}

function Chosen({
  tools,
  known,
  gone,
  onChange,
}: {
  tools: RoutineTools;
  known?: InventoryTool[];
  gone: string[];
  onChange: (tools: RoutineTools) => void;
}) {
  const { mcp, files, shell, subagents } = tools;
  const own: [string, Partial<RoutineTools>][] = [];
  if (files !== "none") own.push([FILES[files], { files: "none" }]);
  if (subagents) own.push(["Sub-agents", { subagents: false }]);
  if (shell) own.push(["Shell", { shell: false }]);
  const total = mcp.length + own.length;
  if (total === 0) return <p className={styles.help}>Nothing chosen yet.</p>;

  // Those that only read last: the others are what to look at.
  const reads = splitTools(tools, known).reads.map((t) => t.name);
  const sorted = [...mcp.filter((n) => !reads.includes(n)), ...reads];

  const chip = (
    key: string,
    label: string,
    without: Partial<RoutineTools>,
    changes: boolean,
    note?: string,
  ) => (
    <li key={key} title={key} data-changes={changes}>
      <span>
        {label}
        {note && <small> {note}</small>}
      </span>
      <button
        type="button"
        className="ghost"
        aria-label={`Take away ${label}`}
        onClick={() => onChange({ ...tools, ...without })}
      >
        <CloseIcon size={12} />
      </button>
    </li>
  );
  return (
    <ul className={styles.chips} aria-label={`Chosen: ${total}`}>
      {own.map(([label, without]) =>
        chip(
          label,
          label,
          without,
          "shell" in without || (files === "edit" && "files" in without),
        ),
      )}
      {sorted.map((name) => {
        const { server, label } = toolParts(name);
        return chip(
          name,
          label,
          { mcp: mcp.filter((n) => n !== name) },
          !!known && !reads.includes(name),
          gone.includes(name) ? "not here now" : server,
        );
      })}
    </ul>
  );
}

function Server({
  server,
  wanted,
  chosen,
  onChange,
}: {
  server: InventoryServer;
  wanted: string;
  chosen: string[];
  onChange: (mcp: string[]) => void;
}) {
  const [opened, setOpened] = useState(false);
  const { name, tools } = server;
  const open = opened || !!wanted;
  const shown = wanted ? matching(server, wanted) : tools;
  const picked = tools.filter((t) => chosen.includes(t.name));
  const reads = tools.filter((t) => t.reads);
  const onlyReads =
    reads.length > 0 &&
    picked.length === reads.length &&
    picked.every((t) => t.reads);

  const others = chosen.filter((n) => !tools.some((t) => t.name === n));
  const toggle = (tool: InventoryTool) =>
    onChange(
      chosen.includes(tool.name)
        ? chosen.filter((n) => n !== tool.name)
        : [...chosen, tool.name],
    );
  const group = (title: string, list: InventoryTool[]) =>
    list.length > 0 && (
      <fieldset className={styles.group}>
        <legend>{title}</legend>
        {list.map((t) => (
          <Check
            key={t.name}
            checked={chosen.includes(t.name)}
            onChange={() => toggle(t)}
            label={t.label}
            help={runsQuery(t) ? "can change data" : undefined}
          />
        ))}
      </fieldset>
    );

  const status = STATUS[server.status];
  return (
    <section aria-label={name}>
      <div className={styles.server}>
        <span className={styles.serverName}>
          {name}
          <small>
            {status ||
              (tools.length === 0
                ? "No tools"
                : `${picked.length} of ${tools.length}`)}
          </small>
        </span>
        {/* Not while searching: it would also tick what is not shown. */}
        {reads.length > 0 && !wanted && (
          <button
            type="button"
            aria-pressed={onlyReads}
            aria-label={`${name}: reading only`}
            onClick={() =>
              onChange(
                onlyReads ? others : [...others, ...reads.map((t) => t.name)],
              )
            }
          >
            Reading only
          </button>
        )}
        {tools.length > 0 && !wanted && (
          <button
            type="button"
            aria-expanded={open}
            aria-label={`${name}: choose`}
            onClick={() => setOpened(!open)}
          >
            Choose
            <span className={styles.caret} data-open={open}>
              <CaretIcon />
            </span>
          </button>
        )}
      </div>
      {open && (
        <>
          {group(
            "Only reads",
            shown.filter((t) => t.reads),
          )}
          {group(
            "Can change or send",
            shown.filter((t) => !t.reads),
          )}
        </>
      )}
    </section>
  );
}

function Check({
  checked,
  onChange,
  label,
  help,
}: {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label: string;
  help?: string;
}) {
  return (
    <label className={styles.check}>
      <input
        type="checkbox"
        checked={checked}
        onChange={(e) => onChange(e.target.checked)}
      />
      <span>
        {label}
        {help && <small> {help}</small>}
      </span>
    </label>
  );
}
