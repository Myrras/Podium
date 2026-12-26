/** Make a routine or change one. What is typed is kept until it is saved. */

import { useId, useRef, useState } from "react";

import { toIpcError } from "../../ipc/commands";
import type { JobId } from "../../ipc/jobs";
import {
  routineDraftAccept,
  type InventoryTool,
  type Routine,
  type RoutineDraft,
  type RoutineFields,
  type RoutineModel,
  type RoutinePlace,
  type RoutineSchedule,
  type RoutineTools,
  type Weekday,
} from "../../ipc/routines";
import { OFFICE } from "../../lib/floor/types";
import {
  DECIDE,
  mayLine,
  modelName,
  MODELS,
  placeName,
  scheduleLine,
  toolsOf,
  WEEKDAYS,
} from "../../lib/routines";
import { useDraft, useDraftStore } from "../../state/draftStore";
import { useProjectStore } from "../../state/projectStore";
import { routineDraftKey, useRoutineStore } from "../../state/routineStore";
import { useAutoGrow } from "../jobs/useAutoGrow";
import { RoutineRuns } from "./RoutineRuns";
import { ToolPicker } from "./ToolPicker";
import { useInventory } from "./useInventory";
import styles from "./Routines.module.css";

/** Every field of every kind of schedule, so switching the kind loses nothing. */
interface When {
  type: RoutineSchedule["type"];
  minutes: string;
  days: Weekday[];
  from: string;
  to: string;
  times: string[];
}

interface Draft {
  name: string;
  prompt: string;
  place: RoutinePlace;
  when: When;
  tools: RoutineTools;
  model: RoutineModel;
}

const NEW: Draft = {
  name: "",
  prompt: "",
  place: { type: "office" },
  when: {
    type: "hand",
    minutes: "30",
    // Or it goes on all night.
    days: ["mon", "tue", "wed", "thu", "fri"],
    from: "08:00",
    to: "18:00",
    times: ["09:00"],
  },
  tools: { mcp: [], files: "none", shell: false, subagents: false },
  model: "sonnet",
};

function draftOf({ schedule: s, ...routine }: RoutineFields): Draft {
  const when: When = { ...NEW.when, type: s.type };
  if (s.type !== "hand") when.days = s.days;
  if (s.type === "at") when.times = s.times;
  if (s.type === "every") {
    when.minutes = String(s.minutes);
    when.from = s.from ?? "";
    when.to = s.to ?? "";
  }
  return { ...routine, when };
}

function scheduleOf(when: When): RoutineSchedule {
  const { type, days } = when;
  if (type === "hand") return { type };
  if (type === "at")
    return { type, times: [...new Set(when.times)].sort(), days };
  return {
    type,
    minutes: Number(when.minutes),
    days,
    ...(when.from && { from: when.from, to: when.to }),
  };
}

const FIELDS = {
  name: "Name",
  place: "Place",
  prompt: "Task",
  when: "When",
  model: "Model",
  tools: "Tools",
} as const;
type Field = keyof typeof FIELDS;

/** A draft as it is kept, with what it was made on. */
interface Kept extends Draft {
  /** The routine when it was last typed in. */
  base?: Draft;
  /** What both had changed by then. */
  clash?: Field[];
}

/** A field as it would be saved, to compare. */
function valueOf(draft: Draft, field: Field): string {
  if (field === "place")
    return draft.place.type === "office" ? "" : draft.place.root;
  if (field === "when") return JSON.stringify(scheduleOf(draft.when));
  if (field === "tools") {
    const { mcp, files, shell, subagents } = draft.tools;
    return JSON.stringify([[...mcp].sort(), files, shell, subagents]);
  }
  return draft[field].trim();
}

/**
 * The kept form over the routine of now: what the user did not touch follows
 * the routine. `both` names what the two changed, where the user's stays.
 */
function merge({ base, clash = [], ...draft }: Kept, now: Draft) {
  const shown: Draft = { ...draft };
  const both: Field[] = [];
  for (const field of Object.keys(FIELDS) as Field[]) {
    const mine = valueOf(draft, field);
    const theirs = valueOf(now, field);
    if (mine === theirs) continue;
    const was = base && valueOf(base, field);
    if (was === mine) Object.assign(shown, { [field]: now[field] });
    else if (was !== theirs || clash.includes(field)) both.push(field);
  }
  return { shown, both };
}

type Problems = Partial<Record<"name" | "prompt" | "when", string>>;

function problemsOf({ name, prompt, when }: Draft): Problems {
  const problems: Problems = {};
  if (!name.trim()) problems.name = "Give it a name.";
  if (!prompt.trim()) problems.prompt = "Say what it has to do.";
  const minutes = Number(when.minutes);
  if (when.type === "every") {
    if (!Number.isInteger(minutes) || minutes < 1 || minutes > 1440)
      problems.when = "Fill in 1 to 1440 minutes.";
    else if (!when.from !== !when.to)
      problems.when = "Fill in both hours, or neither.";
  }
  if (when.type === "at" && !(when.times.length && when.times.every(Boolean)))
    problems.when = "Fill in every time.";
  return problems;
}

export function RoutineForm({
  routine,
  proposal,
  onBack,
}: {
  /** The one to change; without it the form makes one. */
  routine?: Routine;
  /** What an agent proposes, to change first: saving it agrees with it. */
  proposal?: { job: JobId; draft: RoutineDraft; fields: RoutineFields };
  /** To the list, with what to say there and the routine it is about. */
  onBack: (said?: string, id?: string) => void;
}) {
  const put = useRoutineStore((s) => s.put);
  const key = proposal
    ? `proposal:${proposal.draft.id}`
    : routineDraftKey(routine?.id ?? "new");
  const start = proposal?.fields ?? routine;
  const [kept, keep] = useDraft<Kept>(key, start ? draftOf(start) : NEW);
  // A proposal is checked by the backend instead.
  const stored = proposal || !routine ? undefined : draftOf(routine);
  const { shown: draft, both } = stored
    ? merge(kept, stored)
    : { shown: kept, both: [] };
  const typed = useDraftStore((s) => !!s[key]);
  const projects = useProjectStore((s) => s.projects);
  const [tried, setTried] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const formRef = useRef<HTMLFormElement>(null);
  const uid = useId();

  const { name, prompt, model, tools, when } = draft;
  const change = (part: Partial<Draft>) =>
    keep({ ...draft, ...part, base: stored, clash: both });

  // Only as it is now: a project gets another id every time it opens.
  const place: RoutinePlace =
    draft.place.type === "office" ? draft.place : openPlace(draft.place);
  function openPlace(closed: Extract<RoutinePlace, { type: "project" }>) {
    const { root } = closed;
    const now = projects.find((p) => p.root === root);
    return {
      type: "project" as const,
      ...(now && { id: now.id }),
      root,
      name: now?.name ?? closed.name,
    };
  }
  const from = useInventory(place);
  const known = toolsOf(from.inventory);

  /** A field of the routine as it is now, in words. */
  function nowIs(field: Field, now: Routine): string {
    if (field === "place") return placeName(now.place, projects);
    if (field === "when") return scheduleLine(now.schedule);
    if (field === "model") return modelName(now.model);
    if (field === "tools") return mayLine(now.tools, known);
    return now[field];
  }

  const problems = tried ? problemsOf(draft) : {};
  const errorId = (field: keyof Problems) =>
    problems[field] ? `${uid}-${field}` : undefined;

  async function save() {
    setTried(true);
    setError("");
    const wrong = Object.keys(problemsOf(draft))[0];
    if (wrong) {
      formRef.current
        ?.querySelector<HTMLElement>(
          `[data-field="${wrong}"] :is(input, textarea)`,
        )
        ?.focus();
      return;
    }
    if (busy) return;
    const fields: RoutineFields = {
      name: name.trim(),
      prompt: prompt.trim(),
      place,
      schedule: scheduleOf(when),
      tools,
      model,
    };
    // A schedule that is new starts by itself; one that was off stays off.
    const on =
      fields.schedule.type !== "hand" &&
      (!routine || routine.schedule.type === "hand" || routine.on);
    setBusy(true);
    try {
      const saved = proposal
        ? await routineDraftAccept(proposal.job, proposal.draft.id, fields)
        : await put(fields, on, routine?.id);
      // What was typed meanwhile is kept.
      if (useDraftStore.getState()[key] === kept) keep(undefined);
      onBack(`Saved ${fields.name}. ${mayLine(tools, known)}`, saved?.id);
    } catch (e) {
      setError(toIpcError(e).message);
      setBusy(false);
    }
  }

  return (
    <>
      <div className={styles.formTop}>
        <button
          type="button"
          className={`${styles.back} ghost`}
          autoFocus={!!start}
          onClick={() => onBack()}
        >
          ← Back
        </button>
        {typed && (
          <span className={styles.typed}>
            Not saved yet
            <button type="button" onClick={() => keep(undefined)}>
              {start ? "Undo changes" : "Start over"}
            </button>
          </span>
        )}
      </div>
      {routine && <RoutineRuns runs={routine.runs} />}
      <form
        ref={formRef}
        className={styles.form}
        aria-label={start ? start.name : "New routine"}
        noValidate
        onSubmit={(e) => {
          e.preventDefault();
          void save();
        }}
      >
        <div data-field="name">
          <label className={styles.field}>
            Name
            <input
              value={name}
              maxLength={60}
              autoFocus={!start}
              aria-describedby={errorId("name")}
              aria-invalid={!!problems.name}
              onChange={(e) => change({ name: e.target.value })}
            />
          </label>
          <Problem id={errorId("name")} text={problems.name} />
        </div>

        <label className={styles.field}>
          Place
          <Places place={place} onChange={(next) => change({ place: next })} />
        </label>

        <div data-field="prompt">
          <Task
            prompt={prompt}
            skills={from.inventory?.skills}
            problem={problems.prompt}
            errorId={errorId("prompt")}
            onChange={(next) => change({ prompt: next })}
          />
        </div>

        <div data-field="when">
          <Schedule
            when={when}
            describedBy={errorId("when")}
            onChange={(part) => change({ when: { ...when, ...part } })}
          />
          <Problem id={errorId("when")} text={problems.when} />
        </div>

        <label className={styles.field}>
          Model
          <select
            value={model}
            onChange={(e) => change({ model: e.target.value as RoutineModel })}
          >
            {MODELS.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </label>

        <ToolPicker
          tools={tools}
          onChange={(next) => change({ tools: next })}
          from={from}
          place={placeName(place, projects)}
        />

        <SaveBar
          tools={tools}
          known={known}
          busy={busy}
          error={error}
          label={proposal ? DECIDE[proposal.draft.action] : "Save"}
          notice={
            routine &&
            both.length > 0 && (
              <div className={styles.may} role="status">
                Changed since you began:{" "}
                {both.map((field) => FIELDS[field]).join(", ")}. Saving replaces
                that with what you have here.
                {both.map((field) => (
                  <div key={field}>
                    {FIELDS[field]} now: {nowIs(field, routine)}
                  </div>
                ))}
              </div>
            )
          }
        >
          {routine && <Remove routine={routine} onGone={onBack} />}
        </SaveBar>
      </form>
    </>
  );
}

function Problem({ id, text }: { id?: string; text?: string }) {
  if (!text) return null;
  return (
    <p id={id} className={styles.error} role="alert">
      {text}
    </p>
  );
}

function SaveBar({
  tools,
  known,
  busy,
  error,
  label,
  notice,
  children,
}: {
  tools: RoutineTools;
  known?: InventoryTool[];
  busy: boolean;
  error: string;
  label: string;
  notice: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <div className={styles.saveBar}>
      {error && (
        <p className={styles.error} role="alert">
          Could not save it: {error}
        </p>
      )}
      <p className={styles.may}>{mayLine(tools, known)}</p>
      {notice}
      <div className={styles.actions}>
        {children}
        <button type="submit" className="primary" aria-disabled={busy}>
          {label}
        </button>
      </div>
    </div>
  );
}

function Remove({
  routine,
  onGone,
}: {
  routine: Routine;
  onGone: (said: string) => void;
}) {
  const remove = useRoutineStore((s) => s.remove);
  const [asking, setAsking] = useState(false);
  const [error, setError] = useState("");
  if (!asking)
    return (
      <button
        type="button"
        className="danger"
        onClick={() => {
          setError("");
          setAsking(true);
        }}
      >
        Remove
      </button>
    );
  return (
    <div
      className={styles.confirm}
      role="group"
      aria-label={`Remove ${routine.name}?`}
      onKeyDown={(e) => {
        if (e.key !== "Escape") return;
        e.stopPropagation();
        setAsking(false);
      }}
    >
      <span>
        Remove {routine.name}? A run that is going on finishes.
        {error && (
          <span className={styles.error} role="alert">
            {" "}
            Could not remove it: {error}
          </span>
        )}
      </span>
      <button
        type="button"
        className="danger"
        onClick={() =>
          void remove(routine.id).then(
            () => onGone(`Removed ${routine.name}.`),
            (e) => setError(toIpcError(e).message),
          )
        }
      >
        Remove
      </button>
      <button type="button" autoFocus onClick={() => setAsking(false)}>
        Keep
      </button>
    </div>
  );
}

function Places({
  place,
  onChange,
}: {
  place: RoutinePlace;
  onChange: (place: RoutinePlace) => void;
}) {
  const projects = useProjectStore((s) => s.projects);
  const closed = place.type === "project" && !place.id;
  return (
    <select
      value={place.type === "office" ? OFFICE.root : place.root}
      onChange={(e) => {
        const project = projects.find((p) => p.root === e.target.value);
        // Its own closed project is no change.
        if (project) {
          const { id, root, name } = project;
          onChange({ type: "project", id, root, name });
        } else if (e.target.value === OFFICE.root) onChange({ type: "office" });
      }}
    >
      <option value={OFFICE.root}>{OFFICE.name}</option>
      {projects.map((p) => (
        <option key={p.root} value={p.root}>
          {placeName(p, projects)}
        </option>
      ))}
      {closed && (
        <option value={place.root}>
          {placeName(place, projects)} (not open)
        </option>
      )}
    </select>
  );
}

const SKILL = /^\s*\/(\S+)\s*/;

function Task({
  prompt,
  skills,
  problem,
  errorId,
  onChange,
}: {
  prompt: string;
  skills?: { name: string; description: string }[];
  problem?: string;
  errorId?: string;
  onChange: (prompt: string) => void;
}) {
  const ref = useRef<HTMLTextAreaElement>(null);
  useAutoGrow(ref, prompt);
  const picked = SKILL.exec(prompt)?.[1] ?? "";
  const skill = skills?.find((s) => s.name === picked);
  return (
    <>
      <label className={styles.field}>
        Task
        <textarea
          ref={ref}
          rows={3}
          className={styles.task}
          value={prompt}
          placeholder="What does it have to do each time?"
          aria-describedby={errorId}
          aria-invalid={!!problem}
          onChange={(e) => onChange(e.target.value)}
        />
      </label>
      <Problem id={errorId} text={problem} />
      <label className={`${styles.field} ${styles.skill}`}>
        Start with a skill
        <select
          value={picked}
          disabled={!skills}
          onChange={(e) => {
            const rest = prompt.replace(SKILL, "");
            onChange(e.target.value ? `/${e.target.value} ${rest}` : rest);
          }}
        >
          <option value="">No skill</option>
          {picked && !skill && (
            <option value={picked}>
              {picked}
              {skills && " (not found here)"}
            </option>
          )}
          {skills?.map((s) => (
            <option key={s.name} value={s.name}>
              {s.name}
            </option>
          ))}
        </select>
      </label>
      {skill?.description && (
        <p className={`${styles.help} ${styles.clamp}`}>{skill.description}</p>
      )}
    </>
  );
}

function Schedule({
  when,
  describedBy,
  onChange,
}: {
  when: When;
  describedBy?: string;
  onChange: (part: Partial<When>) => void;
}) {
  const { type, days, times } = when;
  return (
    <fieldset className={styles.schedule}>
      <legend className="visually-hidden">When it runs</legend>
      <label className={styles.field}>
        When
        <select
          value={type}
          onChange={(e) => onChange({ type: e.target.value as When["type"] })}
        >
          <option value="hand">Only by hand</option>
          <option value="every">Every so many minutes</option>
          <option value="at">At set times</option>
        </select>
      </label>
      {type === "every" && (
        <div className={styles.inline}>
          <label>
            Minutes
            <input
              type="number"
              min={1}
              max={1440}
              value={when.minutes}
              aria-describedby={describedBy}
              onChange={(e) => onChange({ minutes: e.target.value })}
            />
          </label>
          <label>
            From
            <input
              type="time"
              value={when.from}
              onChange={(e) => onChange({ from: e.target.value })}
            />
          </label>
          <label>
            To
            <input
              type="time"
              value={when.to}
              onChange={(e) => onChange({ to: e.target.value })}
            />
          </label>
          {(when.from || when.to) && (
            <button
              type="button"
              onClick={() => onChange({ from: "", to: "" })}
            >
              All day
            </button>
          )}
        </div>
      )}
      {type === "at" && (
        <div className={styles.inline}>
          {times.map((time, i) => (
            <span key={i} className={styles.time}>
              <input
                type="time"
                aria-label={`Time ${i + 1}`}
                aria-describedby={describedBy}
                value={time}
                onChange={(e) =>
                  onChange({
                    times: times.map((t, j) => (j === i ? e.target.value : t)),
                  })
                }
              />
              {times.length > 1 && (
                <button
                  type="button"
                  className="ghost"
                  aria-label={`Take away time ${i + 1}`}
                  onClick={() =>
                    onChange({ times: times.filter((_, j) => j !== i) })
                  }
                >
                  ×
                </button>
              )}
            </span>
          ))}
          {times.length < 24 && (
            <button
              type="button"
              onClick={() => onChange({ times: [...times, ""] })}
            >
              Add a time
            </button>
          )}
        </div>
      )}
      {type !== "hand" && (
        <div className={styles.days} role="group" aria-label="Days">
          {WEEKDAYS.map(([day, label]) => (
            <button
              key={day}
              type="button"
              aria-pressed={days.includes(day)}
              onClick={() =>
                onChange({
                  days: days.includes(day)
                    ? days.filter((d) => d !== day)
                    : WEEKDAYS.flatMap(([d]) =>
                        d === day || days.includes(d) ? [d] : [],
                      ),
                })
              }
            >
              {label}
            </button>
          ))}
          {days.length === 0 && <span className={styles.help}>Every day</span>}
        </div>
      )}
    </fieldset>
  );
}
