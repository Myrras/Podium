import type { JobId, JobSummary, Outgoing, ThreadEntry } from "../ipc/jobs";
import type { ProcessId } from "../ipc/types";

type Jobs = Record<JobId, JobSummary>;

/** What the empty job list offers to try; a click fills the input. */
export const EXAMPLE_REQUESTS = [
  "Fix the failing test",
  "Explain how this project is put together",
  "Write release notes for the last changes",
];

/** As people read a name: "Y o\u200bu" and "ＹＯＵ" are "You" too. */
export const looks = (name: string) =>
  name
    .normalize("NFKC")
    .replace(/[\p{C}\p{Z}]/gu, "")
    .toLowerCase();

/**
 * The colleague who asked for the job, `null` when the user did. Anyone can
 * call themselves "You" in Slack: then it says that this is a colleague.
 */
export function askerOf(job: JobSummary | null): string | null {
  if (job?.origin.type !== "colleague") return null;
  const { name } = job.origin;
  const taken = ["You", "Agent", "Dispatcher", "Podium", job.agent?.name ?? ""];
  return taken.map(looks).includes(looks(name)) ? `${name} (colleague)` : name;
}

/**
 * Podium's question about a colleague's words (`ask_about_held` in the core),
 * without those words when `above` is exactly them. Any other text as it is.
 */
export function withoutQuote(
  { origin }: JobSummary,
  text: string,
  above?: ThreadEntry,
): string {
  if (origin.type !== "colleague" || above?.from !== "colleague") return text;
  const asker = `\nAsked by: ${origin.name} (${origin.source})`;
  const end = text.indexOf(asker) + asker.length;
  return text.includes(asker) && text.slice(end) === `\n${above.text}`
    ? text.slice(0, end)
    : text;
}

/** What a conversation is, by its id; `null` when that does not say. */
export function placeOf(source: string, conversation: string): string | null {
  const ends = (end: string) => conversation.endsWith(end);
  if (source.toLowerCase() === "slack")
    return (
      { D: "direct message", G: "group chat", C: "channel" }[
        conversation.charAt(0)
      ] ?? null
    );
  if (ends("@unq.gbl.spaces")) return "direct message";
  if (ends("@thread.v2")) return "group chat";
  if (ends("@thread.tacv2") || ends("@thread.skype")) return "channel";
  return null;
}

/**
 * Whether Podium can write back where this job was asked. As `Address::of` in
 * the core, which has the last word: in a channel only in a thread.
 */
export function canReach({ origin }: JobSummary): boolean {
  if (origin.type !== "colleague") return false;
  const place = placeOf(origin.source, origin.conversation);
  if (place !== "channel") return place !== null;
  return (
    origin.source.toLowerCase() === "slack" &&
    origin.thread !== origin.conversation
  );
}

/** The job the agent in this process works on; the latest one if it had several. */
export function jobOfProcess(
  jobs: Jobs,
  order: JobId[],
  processId: ProcessId,
): JobSummary | undefined {
  const id = order.find((j) => jobs[j]?.agent?.processId === processId);
  return id === undefined ? undefined : jobs[id];
}

/** The id of what the user has to decide here: a question or a proposal. */
export const asksYou = (job?: JobSummary | null): string | undefined =>
  job?.question?.to === "you" ? job.question.id : job?.routineDraft?.id;

/** The question or answer for the colleague that waits for the user, if any. */
export function unsent(job: JobSummary): Outgoing | undefined {
  return job.outgoing?.find(
    (o) =>
      (o.kind === "question" || o.kind === "answer") &&
      (o.state === "draft" || o.state === "failed" || o.state === "unknown"),
  );
}

/** That message in a few words; `null` when none waits, or a question does first. */
export function toSend(job: JobSummary | null): string | null {
  const out = job && !asksYou(job) && unsent(job);
  return out
    ? `${out.kind === "question" ? "a question" : "an answer"} to send`
    : null;
}

/** Marks a job with such a message, as a letter and never as an emoji. */
export const SEND_MARK = "\u2709\ufe0e";

/** Jobs by what they ask of the user. `order` is newest update first. */
export function groupJobs(jobs: Jobs, order: JobId[]) {
  const all = order.flatMap((id) => jobs[id] ?? []);
  const needsUser = (j: JobSummary) =>
    j.state === "needsYou" || (j.state !== "ready" && !!unsent(j));
  return {
    /** Waits for the user: questions, then results; the longest waiting first. */
    forYou: [
      ...all.filter(needsUser).reverse(),
      ...all.filter((j) => j.state === "ready").reverse(),
    ],
    underway: all.filter(
      (j) => (j.state === "starting" || j.state === "working") && !needsUser(j),
    ),
    done: all.filter((j) => j.state === "done" && !needsUser(j)),
  };
}
