/**
 * The personal assistant's chat log.
 *
 * The backend persists the conversation, so the log is *hydrated* from the
 * stored transcript on startup and grows from there: turns are appended
 * locally when the user sends, and from the `assistant:event` stream as the
 * backend parses the headless session's output. Actions the assistant ran show
 * as cards in the same log, and actions the autonomy gate held back show as
 * proposal cards the user confirms or rejects here. Podium's own nudges
 * arrive as notice rows. Starting a new conversation clears both sides.
 */

import { create } from "zustand";

import {
  assistantAutonomyGet,
  assistantAutonomySet,
  assistantInterrupt,
  assistantMemoryGet,
  assistantMemorySet,
  assistantNewConversation,
  assistantPollingGet,
  assistantPollingSet,
  assistantEnabledGet,
  assistantEnabledSet,
  assistantProactivityGet,
  assistantProactivitySet,
  assistantQueueEdit,
  assistantQueueRemove,
  assistantQueueSendNow,
  assistantResolveProposal,
  assistantSetResponseState,
  assistantResponseReply,
  assistantSpeak,
  assistantTranscribe,
  assistantResponsesList,
  assistantSend,
  assistantSubagentStop,
  assistantSubagentsList,
  assistantTranscript,
  toIpcError,
} from "../ipc/commands";
import type {
  Attachment,
  AssistantEvent,
  AutonomyMode,
  PollingSettings,
  ProcessId,
  ProcessStatus,
  QueuedMessage,
  ResponseItem,
  ResponseState,
  SubagentInfo,
} from "../ipc/types";
import { notifyAssistant } from "../lib/notify";
import { textPreview } from "../lib/textPreview";
import { viewedAgentId } from "./agentActivityStore";
import { useFloorStore } from "./floorStore";
import { useLayoutStore } from "./layoutStore";

/**
 * Is the user already looking at the assistant's Responses list? True only
 * when the app window is focused and the assistant is on screen (Project
 * mode: the pane is open; Floor mode: the front desk popover is open) — the
 * same "don't ping the window you're watching" rule `agentActivityStore`
 * applies to agents.
 */
function isAssistantVisible(): boolean {
  if (!document.hasFocus()) return false;
  return useLayoutStore.getState().mode === "floor"
    ? useFloorStore.getState().deskPopover !== null
    : useLayoutStore.getState().assistantOpen;
}

export type ChatRole =
  | "user"
  | "assistant"
  | "tool"
  | "notice"
  /**
   * An action that came back as an error; `text` is the raw error. The panel
   * folds it into the run of action rows around it. Persisted under
   * `TranscriptRole::ToolFailed` (rows from before that existed replay as
   * plain notices).
   */
  | "toolFailed"
  | "proposal"
  /**
   * Podium spoke to the *assistant*, not the user — an internal nudge (an
   * agent finished, a to-do is lingering, …) carrying instruction text meant
   * for the assistant to act on. Kept out of `"notice"` so the log never
   * renders it as a message written to the user; it gets a collapsed, muted
   * marker instead. The backend persists nudges under their own
   * `TranscriptRole::Nudge`, distinct from a real notice (e.g. a tool
   * failure), so a replayed nudge renders the same way after a restart.
   */
  | "nudge"
  /**
   * The user's reply to a Responses item. `text` is `"<label>\n<reply>"` —
   * the first line names the item it answers, the same shape the backend
   * stores under `TranscriptRole::Reply`, so a replayed reply renders alike.
   */
  | "reply";

/**
 * Bumped on every `responsesChanged` snapshot, so a `loadResponses` fetch
 * that started before one can tell its answer is stale.
 */
let responsesSnapshotGen = 0;

/** Same guard for `loadSubagents` against `subagentsChanged` snapshots. */
let subagentsSnapshotGen = 0;

/**
 * The ended sub-agent rows that are past their `expiresAt` at `now`. The
 * backend drops them itself and says so in a snapshot, but that snapshot can
 * come late (a sleeping laptop, a webview held back while its window was
 * hidden), so the store also lets them go on its own.
 */
function expiredSubagents(subagents: SubagentInfo[], now: number): Set<string> {
  return new Set(
    subagents
      .filter((a) => a.expiresAt !== null && Date.parse(a.expiresAt) <= now)
      .map((a) => a.id),
  );
}

/** The one timer for the next row to expire (see `scheduleSubagentExpiry`). */
let subagentExpiryTimer: ReturnType<typeof setTimeout> | null = null;

/**
 * Ids of every Responses item this app run has seen — in a snapshot or in
 * the first load. Only an id not in here is news: a reply that gets restored
 * keeps its id and never pings twice, and what the persisted list already
 * held at launch never pings at all.
 */
const seenResponseIds = new Set<string>();

/**
 * Whether the persisted list has been loaded once. Until then nothing can be
 * told apart from what was already there, so nothing pings.
 */
let responsesBaselined = false;

/** Forget what was seen — for tests, which share this module's state. */
export function resetSeenResponses(): void {
  seenResponseIds.clear();
  responsesBaselined = false;
}

// "question" is absent on purpose: a waiting agent already pings once through
// agentActivityStore's prompt episode (works with the assistant off too).
const PING_REASONS: ResponseItem["reason"][] = ["crashed", "review"];

/**
 * Ping the desktop for Responses items this run has not seen before: the
 * Responses list is the only thing that reaches it. Several new items in one
 * snapshot make one notification — "Needs you" when any of them is, else
 * "FYI" — carrying the newest item's text and a count of the rest. Silent
 * while the user is in the assistant pane, and for an item about the agent
 * they have open (the backend does not file those; this covers the race).
 */
function notifyNewResponses(items: ResponseItem[]): void {
  const fresh = items.filter((i) => !seenResponseIds.has(i.id));
  // Remembered even while off: items the backend restores on turning off
  // are not news when the assistant comes back on.
  for (const i of items) seenResponseIds.add(i.id);
  const { enabled, proactive } = useAssistantStore.getState();
  // `proactive` is the "Desktop notifications" setting.
  if (!enabled || !proactive) return;
  if (!responsesBaselined || fresh.length === 0 || isAssistantVisible()) return;
  const viewing = viewedAgentId();
  // The list is newest first, so is `fresh`.
  // Only what needs the user pings; messages and the rest stay quiet.
  const news = fresh.filter(
    (i) =>
      i.state === "open" &&
      PING_REASONS.includes(i.reason) &&
      (viewing === null || i.processId !== viewing),
  );
  if (news.length === 0) return;
  const title = news.some((i) => i.kind === "needsYou") ? "Needs you" : "FYI";
  const more = news.length > 1 ? ` (+${news.length - 1} more)` : "";
  notifyAssistant(title, `${news[0].text}${more}`);
}

/** Optimistic state change; on failure, back to the backend's list. */
async function setResponseState(
  key: string,
  state: ResponseState,
  set: (fn: (s: AssistantState) => Partial<AssistantState>) => void,
  get: () => AssistantState,
): Promise<void> {
  set((s) => ({
    responses:
      state === "dismissed"
        ? s.responses.filter((r) => r.key !== key)
        : s.responses.map((r) => (r.key === key ? { ...r, state } : r)),
  }));
  try {
    await assistantSetResponseState(key, state);
  } catch (e) {
    // Reload rather than restore: a snapshot may have landed meanwhile.
    set((s) => ({
      messages: [...s.messages, message("notice", toIpcError(e).message)],
    }));
    await get().loadResponses();
  }
}

/** A gated action awaiting (or carrying) the user's decision. */
export interface ChatProposal {
  id: string;
  /** MCP tool the assistant wants to run, e.g. `set_todo_archived`. */
  tool: string;
  /** Its arguments, so the user can see what they are approving. */
  summary: string;
  status: "pending" | "approved" | "rejected" | "failed";
  /** Why the confirmed action failed, if it did. */
  error?: string;
}

export interface ChatMessage {
  id: number;
  role: ChatRole;
  text: string;
  /** Set on `proposal` rows — the card's state. */
  proposal?: ChatProposal;
}

interface AssistantState {
  messages: ChatMessage[];
  /**
   * True from the moment a turn Podium told us about started until its reply
   * ends. Only turns the panel can see count: an external-sources poll or a
   * nudge runs without publishing anything, so this can be `false` while the
   * session is in fact busy. Never use it to predict whether a message will
   * be delivered or queued — the backend answers that (see `send`).
   */
  busy: boolean;
  /** The tool currently running, or `null` between tool calls (still busy). */
  activity: string | null;
  /** How much the assistant may do unasked; mirrors the persisted setting. */
  autonomy: AutonomyMode;
  /** Whether desktop notifications are on (Settings → Notifications). */
  proactive: boolean;
  /**
   * The proactive external-source (Slack/Teams) polling sweep; mirrors the
   * persisted setting. Seeded with the backend's own defaults so the tab
   * shows a sane value before the load round-trip completes.
   */
  polling: PollingSettings;
  /** What the assistant remembers across conversations; `null` until loaded. */
  memory: string | null;
  /** Whether the stored transcript was already replayed this app run. */
  hydrated: boolean;
  /**
   * Messages waiting for the current turn to end (or for the assistant's
   * session to exist at all), oldest first — mirrors the backend's queue
   * exactly via `queueChanged` events; not persisted, so it starts empty on
   * every launch.
   */
  pending: QueuedMessage[];
  /**
   * The Responses list, newest first — mirrors the backend's persisted list
   * via `responsesChanged` snapshots.
   */
  responses: ResponseItem[];
  /** Load the Responses list (on mount). */
  loadResponses: () => Promise<void>;
  /**
   * The assistant's sub-agents, oldest first — mirrors the backend via
   * `subagentsChanged` snapshots, with `process:status` applied in between.
   */
  subagents: SubagentInfo[];
  /**
   * The Slack/Teams sweep is running (`sweeping` events). Not reset when the
   * assistant is switched off: the run still ends with its own event, and
   * the desk shows "off" meanwhile.
   */
  sweeping: boolean;
  /** Load the sub-agent list (on app start). */
  loadSubagents: () => Promise<void>;
  /** Stop (or cancel, while queued) one sub-agent — no confirm, the user's click. */
  stopSubagent: (id: ProcessId) => Promise<void>;
  /** Event applier for `process:status` on a sub-agent's process. */
  applySubagentStatus: (id: ProcessId, status: ProcessStatus) => void;
  /** Drop the ended rows past their `expiresAt` (driven by its own timer). */
  pruneExpiredSubagents: (now?: number) => void;
  /** Tick a Responses item off. */
  /** Park an item (by key) until it changes. */
  parkResponse: (key: string) => Promise<void>;
  /** Bring a parked item back. */
  unparkResponse: (key: string) => Promise<void>;
  dismissResponse: (key: string) => Promise<void>;
  /** Opening an agent handles its open "ready to review" item; asking and crashed stay. */
  handleAgentOpened: (processId: ProcessId) => void;
  /** Reply to a Responses item; returns whether it was accepted. */
  replyResponse: (id: string, text: string) => Promise<boolean>;
  /** Replay the persisted transcript into the log (once, on mount). */
  hydrate: () => Promise<void>;
  /**
   * Drop the conversation and start over (memory is kept). Sub-agents keep
   * running into the new conversation unless `stopSubagents`.
   */
  newConversation: (stopSubagents?: boolean) => Promise<void>;
  /** Load the stored memory (when the user opens the memory view). */
  loadMemory: () => Promise<void>;
  /** Replace the memory; `""` clears it. */
  saveMemory: (content: string) => Promise<void>;
  /** Send a turn; returns whether it was accepted (the input clears then). */
  send: (text: string, attachments?: Attachment[]) => Promise<boolean>;
  /** Push a local notice (e.g. a client-side attachment-limit rejection). */
  pushNotice: (text: string) => void;
  /** Load the stored autonomy mode (on mount). */
  loadAutonomy: () => Promise<void>;
  /** Change the autonomy mode. */
  setAutonomy: (mode: AutonomyMode) => Promise<void>;
  /** Whether the assistant is switched on; off = no session or Responses pings. */
  enabled: boolean;
  /** Load the on/off switch (on app start). */
  loadEnabled: () => Promise<void>;
  /** Turn the assistant on or off; the backend stops its sub-agents on off. */
  setEnabled: (enabled: boolean) => Promise<void>;
  /** Load the stored proactivity setting (Settings → Assistant). */
  loadProactivity: () => Promise<void>;
  /** Turn desktop notifications on or off. */
  setProactivity: (enabled: boolean) => Promise<void>;
  /** Load the stored polling settings (Settings → Assistant). */
  loadPolling: () => Promise<void>;
  /** Replace the polling settings (interval + per-source toggles) as one. */
  setPolling: (settings: PollingSettings) => Promise<void>;
  /** Confirm or reject a proposed action. */
  resolveProposal: (id: string, approved: boolean) => Promise<void>;
  /** Change a waiting user message's text before it is delivered. */
  editPending: (id: string, text: string) => Promise<void>;
  /** Push a waiting user message into the running turn now. */
  sendPendingNow: (id: string) => Promise<void>;
  /** Withdraw a waiting user message. */
  removePending: (id: string) => Promise<void>;
  /** Stop the current turn, if any, and hand the next waiting message over. */
  interrupt: () => Promise<void>;
  /** Fold one backend stream event into the log. */
  apply: (event: AssistantEvent) => void;
  /** Text for the composer to take over (then cleared); `null` = none. */
  draft: string | null;
  setDraft: (text: string | null) => void;
  /** Unsent composer text. Lives here so it outlives AssistantChat unmounting
   *  when the popover closes; cleared only on send. */
  composer: string;
  setComposer: (text: string) => void;
  /** Bumped to ask the composer for focus (the floor's + button). */
  focusRequest: number;
  requestFocus: () => void;
  /** Read replies aloud. Off at every launch; off also stops the voice mid-sentence. */
  voice: boolean;
  setVoice: (on: boolean) => void;
  /** Transcribe a push-to-talk recording and send it as the user's turn. */
  dictate: (audio: Uint8Array) => Promise<void>;
  /**
   * Ticket triage: voice on, then the triage prompt as the user's turn. Only
   * the user starts it; the prompt itself keeps the assistant to drafts.
   */
  startTriage: () => Promise<boolean>;
}

/**
 * The user's turn that starts ticket triage. Drafts only: the assistant reads
 * the queue and writes answers in the chat, never to the ticket system.
 */
export const TRIAGE_PROMPT = `Ticket triage, by voice. Drafts only: post nothing and write nothing anywhere — not to the ticket system, Slack, GitLab or the 2e-lijn artifact — and click nothing in the browser.

1. Get the queue with the tweedelijn-tickets skill: only its read-only steps that list the 2nd-line tickets not yet assigned to anyone (number, subject, customer, deadline). Read each ticket with get-vraag.
2. Go through the tickets one at a time. For each, say in one or two plain sentences (no markdown, no lists) who asks what. Then stop and wait for my verdict.
3. My verdict comes dictated. Draft the answer in the skill's "Antwoorden opstellen" format, as raw HTML in one code block, and name the status group the skill would give it. Do not read the draft out: say "Draft ready", then move on to the next ticket.
4. Say when the queue is done. Stop when I say stop.`;

/** Id of the last chat row read aloud; only newer assistant rows are read. */
let spokenUpTo = 0;

let seq = 0;

/** Read aloud the assistant's rows since the last read-out, as one utterance. */
function speakNewReplies() {
  const { messages, pushNotice } = useAssistantStore.getState();
  const fresh = messages.filter((m) => m.id > spokenUpTo);
  if (fresh.length === 0) return;
  spokenUpTo = fresh[fresh.length - 1].id;
  const text = fresh
    .filter((m) => m.role === "assistant")
    .map((m) => m.text)
    .join("\n\n");
  if (text) {
    assistantSpeak(text).catch((e: unknown) =>
      pushNotice(toIpcError(e).message),
    );
  }
}

function message(
  role: ChatRole,
  text: string,
  proposal?: ChatProposal,
): ChatMessage {
  seq += 1;
  return { id: seq, role, text, proposal };
}

/** Replace one proposal card's state, leaving the rest of the log alone. */
function patchProposal(
  messages: ChatMessage[],
  id: string,
  patch: Partial<ChatProposal>,
): ChatMessage[] {
  return messages.map((m) =>
    m.proposal?.id === id ? { ...m, proposal: { ...m.proposal, ...patch } } : m,
  );
}

export const useAssistantStore = create<AssistantState>((set, get) => ({
  messages: [],
  busy: false,
  activity: null,
  autonomy: "confirm-destructive",
  proactive: true,
  enabled: true,
  polling: {
    intervalMinutes: 10,
    slack: true,
    teams: true,
    scope: {
      slackDms: true,
      slackPublicChannels: true,
      slackPrivateChannels: true,
      slackChannels: [],
      slackPeople: [],
      teams: [],
    },
  },
  memory: null,
  hydrated: false,
  pending: [],
  responses: [],
  subagents: [],
  sweeping: false,
  draft: null,
  setDraft: (draft) => set({ draft }),
  composer: "",
  setComposer: (composer) => set({ composer }),
  focusRequest: 0,
  requestFocus: () => set((s) => ({ focusRequest: s.focusRequest + 1 })),
  voice: false,
  setVoice: (voice) => {
    // Don't read out what was said before the voice came on.
    const { messages } = get();
    spokenUpTo = messages[messages.length - 1]?.id ?? spokenUpTo;
    if (!voice) void assistantSpeak("").catch(() => {});
    set({ voice });
  },
  dictate: async (audio) => {
    try {
      const text = await assistantTranscribe(audio);
      if (text) await get().send(text);
      else
        get().pushNotice("Nothing heard. Hold the mic button while you speak.");
    } catch (e) {
      get().pushNotice(toIpcError(e).message);
    }
  },
  startTriage: async () => {
    if (!get().voice) get().setVoice(true);
    return get().send(TRIAGE_PROMPT);
  },
  loadSubagents: async () => {
    const gen = subagentsSnapshotGen;
    try {
      const subagents = await assistantSubagentsList();
      // A snapshot that landed while this was in flight is newer.
      if (gen === subagentsSnapshotGen) set({ subagents });
    } catch {
      // An empty list is a fine fallback; the next snapshot corrects it.
    }
  },
  stopSubagent: async (id) => {
    try {
      // The phase change arrives as a `subagentsChanged` snapshot.
      await assistantSubagentStop(id);
    } catch (e) {
      set((s) => ({
        messages: [...s.messages, message("notice", toIpcError(e).message)],
      }));
    }
  },
  applySubagentStatus: (id, status) => {
    if (!get().subagents.some((a) => a.id === id)) return;
    set((s) => ({
      subagents: s.subagents.map((a) => (a.id === id ? { ...a, status } : a)),
    }));
  },
  pruneExpiredSubagents: (now = Date.now()) => {
    const expired = expiredSubagents(get().subagents, now);
    if (expired.size === 0) return;
    // A row that dropped off takes its open terminal with it, as for a
    // snapshot without it.
    const layout = useLayoutStore.getState();
    if (layout.openSubagent !== null && expired.has(layout.openSubagent)) {
      layout.clearOpenSubagent();
    }
    set((s) => ({ subagents: s.subagents.filter((a) => !expired.has(a.id)) }));
  },
  loadResponses: async () => {
    const gen = responsesSnapshotGen;
    try {
      const responses = await assistantResponsesList();
      // Whatever the list holds now is not news, snapshot raced or not.
      for (const r of responses) seenResponseIds.add(r.id);
      // A snapshot that landed while this was in flight is newer.
      if (gen === responsesSnapshotGen) set({ responses });
    } catch {
      // An empty list is a fine fallback; the next snapshot corrects it.
    } finally {
      responsesBaselined = true;
    }
  },
  parkResponse: (key) => setResponseState(key, "parked", set, get),
  unparkResponse: (key) => setResponseState(key, "open", set, get),
  dismissResponse: (key) => setResponseState(key, "dismissed", set, get),
  handleAgentOpened: (processId) => {
    for (const r of get().responses) {
      if (
        r.processId === processId &&
        r.reason === "review" &&
        r.state === "open" &&
        r.key.startsWith("agent:")
      )
        void get().dismissResponse(r.key);
    }
  },
  replyResponse: async (id, text) => {
    const trimmed = text.trim();
    if (!trimmed) return false;
    const item = get().responses.find((r) => r.id === id);
    const label = item?.label ?? "Responses item";
    try {
      // Same delivered-or-queued answer as `send`: a queued reply shows as a
      // waiting row instead. The item itself leaves via `responsesChanged`.
      if (await assistantResponseReply(id, trimmed)) {
        set((s) => ({
          messages: [...s.messages, message("reply", `${label}\n${trimmed}`)],
          busy: true,
        }));
      }
      return true;
    } catch (e) {
      set((s) => ({
        messages: [...s.messages, message("notice", toIpcError(e).message)],
      }));
      return false;
    }
  },
  hydrate: async () => {
    // Once per app run: the panel remounts every time it is reopened, and the
    // log it already holds is the same conversation.
    if (get().hydrated) return;
    set({ hydrated: true });
    try {
      const stored = await assistantTranscript();
      // Prepended, not assigned: a turn may have streamed in while this was
      // in flight, and it belongs after the stored rows.
      set((s) => ({
        messages: [
          ...stored.map((e) => message(e.role, e.text)),
          ...s.messages,
        ],
      }));
    } catch {
      // An empty panel is a fine fallback — the conversation is still there.
    }
  },
  newConversation: async (stopSubagents = false) => {
    try {
      await assistantNewConversation(stopSubagents);
      // The backend may have recorded an "undelivered messages" notice as
      // the first row of the now-otherwise-empty transcript (the queue is
      // dropped too, quietly — no `queueChanged` event is sent for it), so
      // re-fetch rather than assuming the log is simply empty.
      const stored = await assistantTranscript();
      set({
        messages: stored.map((e) => message(e.role, e.text)),
        busy: false,
        activity: null,
        pending: [],
      });
    } catch (e) {
      set((s) => ({
        messages: [...s.messages, message("notice", toIpcError(e).message)],
      }));
    }
  },
  loadMemory: async () => {
    try {
      set({ memory: await assistantMemoryGet() });
    } catch (e) {
      set((s) => ({
        memory: "",
        messages: [...s.messages, message("notice", toIpcError(e).message)],
      }));
    }
  },
  saveMemory: async (content) => {
    try {
      await assistantMemorySet(content);
      set({ memory: content });
    } catch (e) {
      set((s) => ({
        messages: [...s.messages, message("notice", toIpcError(e).message)],
      }));
    }
  },
  send: async (text, attachments = []) => {
    const trimmed = text.trim();
    if (!trimmed) return false;
    try {
      // The backend says whether it delivered or queued; only a delivered
      // message gets a chat bubble, because a queued one already shows as a
      // waiting row via `queueChanged`. `busy` is not usable as a stand-in
      // here: a turn Podium started for itself (the external-sources poll, a
      // nudge) leaves a nudge row but publishes nothing that sets `busy` or
      // marks the turn as the user's, so the panel reads as idle while the
      // session is busy — and the bubble it added on that
      // guess put the same message on screen twice, once as sent and once as
      // waiting.
      if (await assistantSend(trimmed, attachments)) {
        set((s) => ({
          messages: [...s.messages, message("user", trimmed)],
          busy: true,
        }));
      }
      return true;
    } catch (e) {
      const err = toIpcError(e);
      // Failures belong in the chat, not only in a toast: the panel is the
      // one place the user follows the conversation.
      set((s) => ({
        messages: [...s.messages, message("notice", err.message)],
      }));
      return false;
    }
  },
  pushNotice: (text) =>
    set((s) => ({ messages: [...s.messages, message("notice", text)] })),
  loadAutonomy: async () => {
    try {
      set({ autonomy: await assistantAutonomyGet() });
    } catch {
      // The panel still works on the default; the backend stays the truth.
    }
  },
  setAutonomy: async (mode) => {
    const previous = get().autonomy;
    set({ autonomy: mode });
    try {
      set({ autonomy: await assistantAutonomySet(mode) });
    } catch (e) {
      set((s) => ({
        autonomy: previous,
        messages: [...s.messages, message("notice", toIpcError(e).message)],
      }));
    }
  },
  loadEnabled: async () => {
    try {
      set({ enabled: await assistantEnabledGet() });
    } catch {
      // Stay on the default; the backend stays the truth.
    }
  },
  setEnabled: async (enabled) => {
    const previous = get().enabled;
    set({ enabled });
    try {
      const stored = await assistantEnabledSet(enabled);
      set({ enabled: stored });
      // Turning off kills the session without a turnEnd/exited event, and
      // drops proposals and the queue backend-side: mirror that here so no
      // spinner or Confirm button outlives them.
      if (!stored) {
        set((s) => ({
          busy: false,
          activity: null,
          pending: [],
          messages: s.messages.map((m) =>
            m.proposal?.status === "pending"
              ? { ...m, proposal: { ...m.proposal, status: "rejected" } }
              : m,
          ),
        }));
      }
    } catch (e) {
      set((s) => ({
        enabled: previous,
        messages: [...s.messages, message("notice", toIpcError(e).message)],
      }));
    }
  },
  loadProactivity: async () => {
    try {
      set({ proactive: await assistantProactivityGet() });
    } catch {
      // The panel still works on the default; the backend stays the truth.
    }
  },
  setProactivity: async (enabled) => {
    const previous = get().proactive;
    set({ proactive: enabled });
    try {
      set({ proactive: await assistantProactivitySet(enabled) });
    } catch (e) {
      set((s) => ({
        proactive: previous,
        messages: [...s.messages, message("notice", toIpcError(e).message)],
      }));
    }
  },
  loadPolling: async () => {
    try {
      set({ polling: await assistantPollingGet() });
    } catch {
      // The panel still works on the default; the backend stays the truth.
    }
  },
  setPolling: async (settings) => {
    const previous = get().polling;
    set({ polling: settings });
    try {
      set({
        polling: await assistantPollingSet(
          settings.intervalMinutes,
          settings.slack,
          settings.teams,
          settings.scope,
        ),
      });
    } catch (e) {
      set((s) => ({
        polling: previous,
        messages: [...s.messages, message("notice", toIpcError(e).message)],
      }));
    }
  },
  resolveProposal: async (id, approved) => {
    // The decision goes to the assistant as a new turn, so the panel is busy
    // again either way.
    set((s) => ({
      messages: patchProposal(s.messages, id, {
        status: approved ? "approved" : "rejected",
      }),
      busy: true,
    }));
    try {
      await assistantResolveProposal(id, approved);
    } catch (e) {
      set((s) => ({
        messages: [
          ...patchProposal(s.messages, id, { status: "pending" }),
          message("notice", toIpcError(e).message),
        ],
        busy: false,
      }));
    }
  },
  editPending: async (id, text) => {
    const trimmed = text.trim();
    if (!trimmed) return;
    const previous = get().pending;
    // Optimistic: `queueChanged` echoes the change back anyway, but this
    // keeps the box feeling responsive while the round trip is in flight.
    set({
      pending: previous.map((p) => (p.id === id ? { ...p, text: trimmed } : p)),
    });
    try {
      await assistantQueueEdit(id, trimmed);
    } catch (e) {
      set((s) => ({
        pending: previous,
        messages: [...s.messages, message("notice", toIpcError(e).message)],
      }));
    }
  },
  sendPendingNow: async (id) => {
    const previous = get().pending;
    // Optimistic like the other queue actions: the row leaves the waiting
    // list at once, and `queueChanged`/`queueItemDelivered` confirm it.
    set({ pending: previous.filter((p) => p.id !== id) });
    try {
      await assistantQueueSendNow(id);
    } catch (e) {
      set((s) => ({
        pending: previous,
        messages: [...s.messages, message("notice", toIpcError(e).message)],
      }));
    }
  },
  removePending: async (id) => {
    const previous = get().pending;
    set({ pending: previous.filter((p) => p.id !== id) });
    try {
      await assistantQueueRemove(id);
    } catch (e) {
      set((s) => ({
        pending: previous,
        messages: [...s.messages, message("notice", toIpcError(e).message)],
      }));
    }
  },
  interrupt: async () => {
    try {
      await assistantInterrupt();
    } catch (e) {
      set((s) => ({
        messages: [...s.messages, message("notice", toIpcError(e).message)],
      }));
    }
  },
  apply: (event) => {
    if (event.type === "responsesChanged") {
      responsesSnapshotGen++;
      notifyNewResponses(event.items);
    }
    if (event.type === "subagentsChanged") {
      subagentsSnapshotGen++;
      // A sub-agent whose row dropped off takes its open terminal with it.
      const layout = useLayoutStore.getState();
      if (
        layout.openSubagent !== null &&
        !event.subagents.some((a) => a.id === layout.openSubagent)
      ) {
        layout.clearOpenSubagent();
      }
    }
    set((s) => {
      switch (event.type) {
        case "message":
          return {
            messages: [...s.messages, message("assistant", event.text)],
          };
        case "tool":
          return {
            activity: event.name,
            messages: [...s.messages, message("tool", event.name)],
          };
        // Podium nudging the assistant, not the user: demoted so it never
        // reads as a message written to them (see the `"nudge"` ChatRole doc).
        case "notice":
          return {
            messages: [...s.messages, message("nudge", event.text)],
          };
        case "toolFailed":
          return {
            messages: [...s.messages, message("toolFailed", event.message)],
          };
        case "proposal":
          // No ping of its own: the backend files a "needs you" Responses
          // item for every proposal, and that is what reaches the desktop.
          return {
            messages: [
              ...s.messages,
              message("proposal", "", {
                id: event.id,
                tool: event.tool,
                summary: event.summary,
                status: "pending",
              }),
            ],
          };
        case "proposalResolved":
          return {
            messages: patchProposal(s.messages, event.id, {
              status: event.error
                ? "failed"
                : event.approved
                  ? "approved"
                  : "rejected",
              error: event.error ?? undefined,
            }),
          };
        case "turnEnd":
          return {
            busy: false,
            activity: null,
            messages: event.error
              ? [
                  ...s.messages,
                  message(
                    "notice",
                    `The turn failed: ${textPreview(event.error, 300)}`,
                  ),
                ]
              : s.messages,
          };
        case "exited":
          return {
            busy: false,
            activity: null,
            messages: [
              ...s.messages,
              message(
                "notice",
                "The assistant session ended. Send another message to start a new one.",
              ),
            ],
          };
        // `started` carries Claude's session id: the backend stores it to
        // resume the conversation later, and it is not chat content.
        case "started":
          return s;
        case "queueChanged":
          return { pending: event.items };
        case "queueNotice":
          return {
            messages: [...s.messages, message("notice", event.text)],
          };
        // A waiting message's turn came up — nothing else announces this,
        // so promote it into the ordinary log and show the panel as busy
        // again (mirrors the optimistic bubble a same-cycle `send()` shows
        // for a message delivered immediately).
        case "queueItemDelivered":
          return {
            busy: true,
            messages: [
              ...s.messages,
              event.replyTo
                ? message("reply", `${event.replyTo}\n${event.text}`)
                : message("user", event.text),
            ],
          };
        case "responsesChanged":
          return { responses: event.items };
        case "subagentsChanged":
          return { subagents: event.subagents };
        case "sweeping":
          return { sweeping: event.active };
      }
    });
    if (event.type === "turnEnd" && get().voice) speakNewReplies();
  },
}));

/**
 * Keep one timer armed for the earliest `expiresAt` in the list, re-armed on
 * every change to it, so an ended row leaves the panel about when the
 * backend drops it — with no other event needed.
 */
function scheduleSubagentExpiry(subagents: SubagentInfo[]) {
  if (subagentExpiryTimer !== null) clearTimeout(subagentExpiryTimer);
  subagentExpiryTimer = null;
  const next = Math.min(
    ...subagents
      .filter((a) => a.expiresAt !== null)
      .map((a) => Date.parse(a.expiresAt as string)),
  );
  if (!Number.isFinite(next)) return;
  subagentExpiryTimer = setTimeout(
    () => useAssistantStore.getState().pruneExpiredSubagents(),
    Math.max(0, next - Date.now()),
  );
}

useAssistantStore.subscribe((state, prev) => {
  if (state.subagents !== prev.subagents) {
    scheduleSubagentExpiry(state.subagents);
  }
});
