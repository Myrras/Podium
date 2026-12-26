/** Fictitious routines for the tests beside these components. */

import type {
  Inventory,
  Routine,
  RoutineDraft,
  RoutineTools,
} from "../../ipc/routines";
import { fieldsOf, toolsOf } from "../../lib/routines";

export const NONE: RoutineTools = {
  mcp: [],
  files: "none",
  shell: false,
  subagents: false,
};

export const webshop = {
  type: "project",
  id: "proj-1",
  root: "/tmp/webshop",
  name: "Webshop",
} as const;

export const routine = (over: Partial<Routine> = {}): Routine => ({
  id: "r-1",
  name: "Sample questions",
  prompt: "Look for new questions",
  place: webshop,
  schedule: {
    type: "every",
    minutes: 3,
    days: ["mon", "tue", "wed", "thu", "fri"],
    from: "08:00",
    to: "18:00",
  },
  tools: NONE,
  model: "sonnet",
  on: true,
  runs: [],
  ...over,
});

const tool = (server: string, label: string, reads: boolean) => ({
  name: `mcp__${server}__${label}`,
  label,
  reads,
});

export const inventory = (over: Partial<Inventory> = {}): Inventory => ({
  cliVersion: "2.1.358",
  skills: [
    { name: "sample-questions", description: "Answers sample questions" },
  ],
  servers: [
    {
      name: "data",
      status: "connected",
      tools: [
        tool("data", "get_rows", true),
        tool("data", "list_tables", true),
        tool("data", "run_query", false),
      ],
    },
    {
      name: "claude.ai Chat",
      status: "connected",
      tools: [
        tool("claude_ai_Chat", "read_channel", true),
        tool("claude_ai_Chat", "send_message", false),
      ],
    },
  ],
  ...over,
});

/** A proposal of an agent's, to make `routine()` unless told otherwise. */
export const proposal = (over: Partial<RoutineDraft> = {}): RoutineDraft => ({
  id: "d-1",
  action: "create",
  fields: fieldsOf(
    routine({
      tools: {
        ...NONE,
        mcp: ["mcp__data__get_rows", "mcp__claude_ai_Chat__send_message"],
      },
    }),
  ),
  tools: toolsOf(inventory()),
  why: "Every 3 minutes,\nas <b>you</b> asked.",
  ...over,
});
