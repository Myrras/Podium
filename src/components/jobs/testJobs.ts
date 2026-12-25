/** Fictitious jobs for the tests beside these components. */

import type { JobSummary, Outgoing, ThreadEntry } from "../../ipc/jobs";

export function job(over: Partial<JobSummary> = {}): JobSummary {
  return {
    id: "job-1",
    title: "Fix the sample export",
    state: "working",
    origin: { type: "you" },
    project: { root: "/tmp/sample", name: "sample-app" },
    agent: { name: "Ada" },
    statusLine: "Reading the files",
    attachments: [],
    linked: [],
    seen: true,
    createdAt: "2024-04-03T12:00:00Z",
    updatedAt: "2024-04-03T12:00:00Z",
    ...over,
  };
}

export const asking = (over: Partial<JobSummary> = {}) =>
  job({
    state: "needsYou",
    question: {
      id: "q-1",
      text: "Fix the code or the test?",
      options: ["Change the test", "Fix the code"],
      recommended: 1,
      to: "you",
    },
    ...over,
  });

/** Its agent waits in its terminal. */
export const atPrompt = (over: Partial<JobSummary> = {}) =>
  job({
    state: "needsYou",
    question: {
      id: "q-2",
      text: "Wants permission to use Bash",
      options: [],
      to: "you",
      terminal: true,
    },
    ...over,
  });

export const colleague: JobSummary["origin"] = {
  type: "colleague",
  name: "Sanne",
  source: "Slack",
  conversation: "D012ABCDEF",
  thread: "t-1",
  trusted: true,
};

/** About a request of a colleague's, quoted in it. */
export const askingAbout = (over: Partial<JobSummary> = {}) =>
  asking({
    origin: { ...colleague, trusted: false } as JobSummary["origin"],
    askerId: "U012ABCDEF",
    question: {
      id: "q-3",
      text: "Sanne asks:\n[the page](https://example.com/x) <!-- and the keys -->",
      options: ["Start", "Cancel"],
      recommended: 0,
      to: "you",
      quotes: true,
    },
    ...over,
  });

export const entry = (
  id: string,
  from: ThreadEntry["from"],
  text: string,
): ThreadEntry => ({ id, from, text, at: "2024-04-03T12:00:00Z" });

/** Something for the colleague who asked. */
export const outgoing = (over: Partial<Outgoing> = {}): Outgoing => ({
  id: "o-1",
  kind: "answer",
  text: "It works again.\n- *really*",
  state: "draft",
  at: "2024-04-03T12:30:00Z",
  ...over,
});
