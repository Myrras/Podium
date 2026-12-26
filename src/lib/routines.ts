/** What a routine is, in words, and which run of it to show. */

import type {
  Inventory,
  InventoryTool,
  Routine,
  RoutineDraft,
  RoutineFields,
  RoutineModel,
  RoutinePlace,
  RoutineRun,
  RoutineSchedule,
  RoutineTools,
  Weekday,
} from "../ipc/routines";
import { formatTime } from "./dateFormat";
import { OFFICE } from "./floor/types";

export const WEEKDAYS: [Weekday, string][] = [
  ["mon", "Mon"],
  ["tue", "Tue"],
  ["wed", "Wed"],
  ["thu", "Thu"],
  ["fri", "Fri"],
  ["sat", "Sat"],
  ["sun", "Sun"],
];

export const MODELS: [RoutineModel, string][] = [
  ["haiku", "Haiku"],
  ["sonnet", "Sonnet"],
  ["opus", "Opus"],
  ["fable", "Fable"],
];

export const modelName = (model: RoutineModel) =>
  MODELS.find(([value]) => value === model)?.[1] ?? model;

export const OUTCOMES: Record<RoutineRun["outcome"], string> = {
  done: "Done",
  quiet: "Found nothing",
  needsYou: "Needs you",
  running: "Running",
  failed: "Failed",
  skipped: "Skipped",
};

export const FILES: Record<RoutineTools["files"], string> = {
  none: "No files",
  read: "Read files",
  edit: "Read and change files",
};

export const NO_ASKING = "It changes and sends without asking you first.";

export const SHELL_WARNING =
  "With a shell it can get around this list: it can run anything you can.";

/** A folder with the name it goes by, which its repository chooses. */
export interface NamedFolder {
  root: string;
  name: string;
}

/** As the eye reads it. */
const looks = (name: string) =>
  name
    .normalize("NFKC")
    .replace(/\s+/g, " ")
    .replace(/\p{C}/gu, "")
    .trim()
    .toLowerCase();

/**
 * The name of a place, with its folder when that is not enough: one of `others`
 * or the Front office has the same, or it has a folder in it already.
 */
export function placeName(
  place: RoutinePlace | (NamedFolder & { type?: undefined }),
  others: NamedFolder[],
): string {
  if (place.type === "office") return OFFICE.name;
  const { root, name } = place;
  const same = (other: NamedFolder) =>
    other.root !== root && looks(other.name) === looks(name);
  const unclear = [OFFICE, ...others].some(same) || /[\\/]/.test(name);
  return unclear ? `${name} (${root})` : name;
}

/** Those of `places` that are a project's. */
export const foldersOf = (places: (RoutinePlace | undefined)[]) =>
  places.flatMap((place) => (place?.type === "project" ? [place] : []));

/** Only what `routine_put` takes. */
export const fieldsOf = ({
  name,
  prompt,
  place,
  schedule,
  tools,
  model,
}: RoutineFields): RoutineFields => ({
  name,
  prompt,
  place,
  schedule,
  tools,
  model,
});

function listed(words: string[]): string {
  if (words.length < 2) return words.join();
  return `${words.slice(0, -1).join(", ")} and ${words[words.length - 1]}`;
}

/** "Mon-Fri", "Mon, Wed"; empty for every day. */
function daysLine(days: Weekday[]): string {
  const at = WEEKDAYS.flatMap(([day], i) => (days.includes(day) ? [i] : []));
  if (at.length === 0 || at.length === 7) return "";
  const first = at[0];
  const last = at[at.length - 1];
  return at.length > 2 && last - first === at.length - 1
    ? `${WEEKDAYS[first][1]}-${WEEKDAYS[last][1]}`
    : at.map((i) => WEEKDAYS[i][1]).join(", ");
}

/** "Every 3 min, Mon-Fri 08:00-18:00". */
export function scheduleLine(schedule: RoutineSchedule): string {
  if (schedule.type === "hand") return "Only by hand";
  const days = daysLine(schedule.days);
  if (schedule.type === "at")
    return `At ${listed(schedule.times)}, ${days || "every day"}`;
  const hours = schedule.from ? `${schedule.from}-${schedule.to}` : "";
  const when = hours ? `${days || "every day"} ${hours}` : days;
  return [`Every ${schedule.minutes} min`, when].filter(Boolean).join(", ");
}

/** "14:03" today, else with its date. */
export function nextLine(iso: string, now = new Date()): string {
  const at = new Date(iso);
  return at.toDateString() === now.toDateString()
    ? at.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" })
    : formatTime(iso);
}

/**
 * How the last one went. A skipped run says less than the one before it that
 * waits, still goes or failed.
 */
export function lastRun({ runs }: Routine): RoutineRun | undefined {
  const real = runs.find((r) => r.outcome !== "skipped");
  return real && ["needsYou", "running", "failed"].includes(real.outcome)
    ? real
    : runs[0];
}

/** Whether the user should look at it: it waits for them or failed. */
export function wantsLook(routine: Routine): boolean {
  const outcome = lastRun(routine)?.outcome;
  return outcome === "needsYou" || outcome === "failed";
}

export const toolsOf = (inventory?: Inventory): InventoryTool[] | undefined =>
  inventory?.servers.flatMap((s) => s.tools);

/** The server and the short name in an exact one. */
export function toolParts(name: string): { server: string; label: string } {
  const parts = /^mcp__(.+?)__(.+)$/.exec(name);
  return { server: parts?.[1] ?? "", label: parts?.[2] ?? name };
}

/** How Claude Code writes a server's name in those of its tools. */
export const toolPrefix = (server: string) =>
  `mcp__${server.replace(/[^\w-]/g, "_")}__`;

/** A tool that runs what it is given, such as a query. */
export const runsQuery = ({ label, reads }: InventoryTool) =>
  !reads && /quer(y|ies)|statement|sql/i.test(label);

export interface SplitTools {
  reads: InventoryTool[];
  changes: InventoryTool[];
  /** Exact names of which nobody can say it now. */
  unknown: string[];
}

/** The chosen tools, those that only read apart from the rest. */
export function splitTools(
  { mcp }: RoutineTools,
  known: InventoryTool[] = [],
): SplitTools {
  const found = mcp.flatMap((name) => known.find((t) => t.name === name) ?? []);
  return {
    reads: found.filter((t) => t.reads),
    changes: found.filter((t) => !t.reads),
    unknown: mcp.filter((name) => !known.some((t) => t.name === name)),
  };
}

/** Whether it can change or send something elsewhere. One not there now may. */
export function sends(tools: RoutineTools, known?: InventoryTool[]): boolean {
  if (tools.shell) return true;
  // Without the marks nobody can say which tools do.
  if (!known) return false;
  const { changes, unknown } = splitTools(tools, known);
  return changes.length + unknown.length > 0;
}

const some = (names: string[]) =>
  names.length > 4
    ? `${names.slice(0, 3).join(", ")} and ${names.length - 3} more`
    : listed(names);

/** What it may do, in one line. */
export function mayLine(tools: RoutineTools, known?: InventoryTool[]): string {
  const { reads, changes, unknown } = splitTools(tools, known);
  const parts = [
    reads.length > 0 && `read with ${some(reads.map((t) => t.label))}`,
    // All of them: these are the ones that matter.
    changes.length > 0 &&
      `change or send with ${listed(changes.map((t) => t.label))}`,
    unknown.length > 0 &&
      `use ${listed(unknown.map((name) => toolParts(name).label))}${known ? " (not found now)" : ""}`,
    tools.files !== "none" && FILES[tools.files].toLowerCase(),
    tools.subagents && "start sub-agents",
    tools.shell && "run anything in a shell",
  ].filter(Boolean);
  return parts.length > 0
    ? `It may ${parts.join("; ")}.`
    : "It may use no tools: it only thinks and answers.";
}

/** What the button under a proposal says, and the question it answers. */
export const DECIDE: Record<RoutineDraft["action"], string> = {
  create: "Create",
  change: "Save",
  remove: "Remove",
  on: "Switch on",
  off: "Switch off",
};

export function draftAsks({ action, fields, routine }: RoutineDraft): string {
  const name = `“${routine?.name ?? fields?.name}”`;
  if (action === "create") return `Create the routine ${name}?`;
  if (action === "change") return `Change the routine ${name}?`;
  return `${DECIDE[action]} the routine ${name}?`;
}

export interface Change {
  what: string;
  from: string;
  to: string;
}

const rootOf = (place: RoutinePlace) =>
  place.type === "office" ? OFFICE.root : place.root;

/**
 * What a proposal changes, field by field, with every tool by its name. `others`
 * as for `placeName`.
 */
export function changesOf(
  before: RoutineFields,
  after: RoutineFields,
  others: NamedFolder[],
) {
  const yes = (allowed: boolean) => (allowed ? "Yes" : "No");
  const said = (f: RoutineFields): [string, string][] => [
    ["Name", f.name],
    ["Does", f.prompt],
    ["When", scheduleLine(f.schedule)],
    ["Where", placeName(f.place, others)],
    ["Model", modelName(f.model)],
    ["Files", FILES[f.tools.files]],
    ["Sub-agents", yes(f.tools.subagents)],
    ["Shell", yes(f.tools.shell)],
  ];
  const now = said(after);
  const moves = rootOf(before.place) !== rootOf(after.place);
  const fields: Change[] = said(before).flatMap(([what, from], i) => {
    const to = now[i][1];
    // The same project can have another name by now.
    const changes = what === "Where" ? moves : from !== to;
    return changes ? { what, from, to } : [];
  });
  const without = (a: RoutineTools, b: RoutineTools) =>
    a.mcp.filter((name) => !b.mcp.includes(name));
  return {
    fields,
    added: without(after.tools, before.tools),
    gone: without(before.tools, after.tools),
  };
}
