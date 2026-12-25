/**
 * The user's rules: the list in Settings → Assistant (`RulesSection`), and the
 * quiet line in a job's thread that offers to make one (`RuleOffer`).
 */

import { useEffect, useState } from "react";

import {
  ruleAdd,
  rulePut,
  ruleRemove,
  rulesList,
  toIpcError,
} from "../ipc/commands";
import type { JobProject, ThreadEntry } from "../ipc/jobs";
import type { Rule, Rules } from "../ipc/types";
import { useDraft, useDraftStore } from "../state/draftStore";
import { useProjectStore } from "../state/projectStore";
import { toastError } from "../state/toastStore";
import { CloseIcon } from "./icons";
import thread from "./jobs/JobThread.module.css";
import styles from "./SettingsModal.module.css";

/** From this many rules on there is a search field. */
const SEARCH_FROM = 10;

type Where = Rule["project"];

const where = (project: Where) =>
  project ? `Only ${project.name}` : "Everywhere";

function failed(e: unknown) {
  toastError("Could not save the rule", toIpcError(e).message);
}

/** A rule as it is typed, before it is saved. */
type RuleDraft = { text: string; project: Where };

const draftKey = (rule?: Rule) => `rule:${rule?.id ?? "new"}`;

function RuleForm({
  rule,
  label,
  submitLabel,
  onSubmit,
  onLeave,
}: {
  /** The one being edited; without it the form adds one. */
  rule?: Rule;
  label: string;
  submitLabel: string;
  onSubmit: (text: string, project: Where) => Promise<boolean>;
  /** Close the form; what was typed is kept. */
  onLeave?: () => void;
}) {
  const [draft, keep] = useDraft<RuleDraft>(draftKey(rule), {
    text: rule?.text ?? "",
    project: rule?.project,
  });
  const { text, project } = draft;
  const open = useProjectStore((s) => s.projects);
  // Its own project may be closed by now; it stays a choice.
  const choices: NonNullable<Where>[] = open.map(({ root, name }) => ({
    root,
    name,
  }));
  if (project && !choices.some((c) => c.root === project.root)) {
    choices.push(project);
  }

  async function submit() {
    if (!text.trim()) return;
    if (await onSubmit(text, project)) keep(undefined);
  }

  return (
    <form
      className={styles.ruleForm}
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <textarea
        rows={2}
        autoFocus={!!rule}
        aria-label={label}
        placeholder={rule ? undefined : "Always …"}
        value={text}
        onChange={(e) => keep({ text: e.target.value, project })}
        onKeyDown={(e) => {
          if (e.key === "Escape" && onLeave) {
            // Or the dialog closes too.
            e.stopPropagation();
            onLeave();
          }
          if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing)
            return;
          e.preventDefault();
          void submit();
        }}
      />
      <div className={styles.ruleActions}>
        <select
          aria-label="Where it counts"
          value={project?.root ?? ""}
          onChange={(e) =>
            keep({
              text,
              project: choices.find((c) => c.root === e.target.value),
            })
          }
        >
          <option value="">Everywhere</option>
          {choices.map((c) => (
            <option key={c.root} value={c.root}>
              {where(c)}
            </option>
          ))}
        </select>
        {onLeave && (
          <button
            type="button"
            onClick={() => {
              keep(undefined);
              onLeave();
            }}
          >
            Cancel
          </button>
        )}
        <button type="submit" disabled={!text.trim()}>
          {submitLabel}
        </button>
      </div>
    </form>
  );
}

export function RulesSection() {
  const [data, setData] = useState<Rules>({ rules: [] });
  const [query, setQuery] = useState("");
  const [editing, setEditing] = useState<string | null>(null);
  /** Removed since the dialog opened, the last one on top. */
  const [removed, setRemoved] = useState<{ rule: Rule; at: number }[]>([]);

  useEffect(() => {
    rulesList()
      .then(setData)
      .catch((e) =>
        toastError("Could not load the rules", toIpcError(e).message),
      );
  }, []);

  async function save(call: Promise<Rules>) {
    try {
      setData(await call);
      return true;
    } catch (e) {
      failed(e);
      return false;
    }
  }

  const drafts = useDraftStore();
  const { rules, problem } = data;
  const wanted = query.trim().toLowerCase();
  const searching = rules.length >= SEARCH_FROM && wanted !== "";
  const shown = rules.filter(
    (r) =>
      !searching ||
      `${r.text} ${where(r.project)}`.toLowerCase().includes(wanted),
  );
  const last = removed[removed.length - 1];
  // The undo line stands where the rule stood.
  const undoAt = last && shown.filter((r) => rules.indexOf(r) < last.at).length;

  const rows = shown.map((rule) => (
    <li key={rule.id} data-off={!rule.on}>
      {editing === rule.id ? (
        <RuleForm
          rule={rule}
          label="Rule"
          submitLabel="Save"
          onLeave={() => setEditing(null)}
          onSubmit={async (text, project) => {
            const ok = await save(
              rulePut({ ...rule, text, project }, rules.indexOf(rule)),
            );
            if (ok) setEditing(null);
            return ok;
          }}
        />
      ) : (
        <div className={styles.row}>
          <span className={`${styles.rowLabel} ${styles.ruleText}`}>
            {rule.text}
            <small className={styles.rowHelp}>
              {where(rule.project)}
              {!!drafts[draftKey(rule)] && " · Your change is not saved yet"}
            </small>
          </span>
          <span className={styles.clientActions}>
            <button
              type="button"
              className="ghost"
              aria-label={`Edit ${rule.text}`}
              onClick={() => setEditing(rule.id)}
            >
              Edit
            </button>
            <button
              type="button"
              className="ghost"
              aria-label={`Remove ${rule.text}`}
              onClick={() => {
                const at = rules.indexOf(rule);
                void save(ruleRemove(rule.id)).then((ok) => {
                  if (ok) setRemoved((list) => [...list, { rule, at }]);
                });
              }}
            >
              Remove
            </button>
            <button
              type="button"
              role="switch"
              aria-checked={rule.on}
              aria-label={rule.text}
              className={styles.toggle}
              data-on={rule.on ? "true" : "false"}
              onClick={() =>
                void save(
                  rulePut({ ...rule, on: !rule.on }, rules.indexOf(rule)),
                )
              }
            />
          </span>
        </div>
      )}
    </li>
  ));
  if (last && undoAt !== undefined) {
    rows.splice(
      undoAt,
      0,
      <li key="undo" className={styles.row}>
        <span className={`${styles.rowHelp} ${styles.ruleText}`} role="status">
          Removed “{last.rule.text}”
        </span>
        <button
          type="button"
          autoFocus
          onClick={() =>
            void save(rulePut(last.rule, last.at)).then((ok) => {
              if (ok) setRemoved((list) => list.slice(0, -1));
            })
          }
        >
          Undo
        </button>
      </li>,
    );
  }

  return (
    <section className={styles.section} aria-label="Rules">
      <h3 className={styles.sectionLabel}>Rules</h3>
      <small className={styles.rowHelp}>
        Agents follow the rules that are on. A rule for one project only goes to
        the agents there.
      </small>
      {problem && (
        <p className={styles.confirmBox} role="alert">
          {problem}
        </p>
      )}
      {rules.length >= SEARCH_FROM && (
        <input
          type="search"
          aria-label="Search rules"
          placeholder="Search rules"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
      )}
      <ul className={styles.rules}>{rows}</ul>
      {searching && shown.length === 0 && (
        <small className={styles.rowHelp}>No rule matches.</small>
      )}
      <RuleForm
        label="New rule"
        submitLabel="Add a rule"
        onSubmit={(text, project) => save(ruleAdd(text, project))}
      />
    </section>
  );
}

/** How a message that is meant to hold from now on begins. */
const SOUNDS_LIKE_A_RULE =
  /^\s*(always|never|from now on|altijd|nooit|voortaan)(?![\p{L}\p{N}_-])/iu;

/** The messages whose offer was taken or closed, so it does not come back. */
const ANSWERED_KEY = "podium.ruleOffers";
const MAX_ANSWERED = 500;

function answered(): string[] {
  try {
    const list: unknown = JSON.parse(
      localStorage.getItem(ANSWERED_KEY) ?? "[]",
    );
    return Array.isArray(list) ? (list as string[]) : [];
  } catch {
    return [];
  }
}

/**
 * "Make this a rule?" under a message the user typed themselves: never under a
 * colleague's or an agent's words, clicked answers included.
 */
export function RuleOffer({
  entry,
  project,
}: {
  entry: ThreadEntry;
  project?: JobProject;
}) {
  const [state, setState] = useState<"ask" | "saved" | "closed">(() =>
    answered().includes(entry.id) ? "closed" : "ask",
  );
  if (
    state === "closed" ||
    entry.from !== "you" ||
    entry.picked ||
    !SOUNDS_LIKE_A_RULE.test(entry.text)
  ) {
    return null;
  }

  function remember() {
    const list = [...answered(), entry.id].slice(-MAX_ANSWERED);
    localStorage.setItem(ANSWERED_KEY, JSON.stringify(list));
  }

  async function add(only: Where) {
    try {
      await ruleAdd(entry.text, only);
      remember();
      setState("saved");
    } catch (e) {
      failed(e);
    }
  }

  if (state === "saved") {
    return (
      <p className={thread.offer} role="status">
        Saved as a rule. Change it in Settings → Assistant.
      </p>
    );
  }
  return (
    <p className={thread.offer}>
      Make this a rule?
      <button type="button" onClick={() => void add(undefined)}>
        Everywhere
      </button>
      {project && (
        <button
          type="button"
          onClick={() => void add({ root: project.root, name: project.name })}
        >
          Only {project.name}
        </button>
      )}
      <button
        type="button"
        className="ghost"
        aria-label="Not a rule"
        title="Close"
        onClick={() => {
          remember();
          setState("closed");
        }}
      >
        <CloseIcon />
      </button>
    </p>
  );
}
