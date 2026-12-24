/**
 * App settings dialog with four tabs: General (appearance, terminal, and on
 * Windows the WSL backend), Agents
 * (per-adapter command override + default arguments, the argument merge
 * mode, and when exited agents are removed), Assistant (autonomy mode, rules,
 * desktop notifications, external polling, trusted colleagues), and
 * MCP (one-click registration of the stdio bridge with external clients like
 * Claude Code and Auggie).
 */

import { useEffect, useRef, useState, type ReactNode } from "react";

import { Whereabouts } from "./jobs/Whereabouts";
import { Modal } from "./Modal";
import { RulesSection } from "./RulesSection";
import { useThemeStore, type ThemeMode } from "../state/themeStore";
import { useSettingsStore } from "../state/settingsStore";
import {
  useSettingsRequestStore,
  type SettingsTabId,
} from "../state/settingsRequestStore";
import { useAssistantStore } from "../state/assistantStore";
import { useIssueStore } from "../state/issueStore";
import { useLayoutStore } from "../state/layoutStore";
import { AUTONOMY_LABELS } from "./AssistantPane";
import { looks, placeOf } from "../lib/jobs";
import { isWindows } from "../lib/platform";
import { chatSubagents, isSubagentLive } from "../lib/subagents";
import {
  assistantColleagueAutoAnswer,
  assistantColleagueRemove,
  assistantColleaguesGet,
  assistantColleagueTrust,
  assistantOnItTextSet,
  agentSettingsGet,
  agentSettingsSetAdapter,
  agentSettingsSetDefaultAdapter,
  agentSettingsSetMergeMode,
  agentSettingsSetSuggestWorktree,
  agentSettingsSetRememberSessions,
  agentSettingsSetRemoveExitedAfter,
  MAX_REMOVE_EXITED_AFTER_MINUTES,
  backendSettingsGet,
  backendSettingsSetNativeDriveProjects,
  backendSettingsSetWslDistro,
  issuesSetupRemove,
  issuesSetupSave,
  mcpClientInstall,
  mcpClientsStatus,
  toIpcError,
} from "../ipc/commands";
import type {
  IssueProvider,
  AgentAdapterConfig,
  AgentSettingsDto,
  AutonomyMode,
  BackendSettingsDto,
  Colleagues,
  McpClientInfo,
  MergeMode,
  SweepScopeEntry,
} from "../ipc/types";
import { toastSuccess, toastError } from "../state/toastStore";
import { playNotifySound } from "../lib/notify";
import { AddIcon, CheckIcon, CopyIcon, MinusIcon } from "./icons";
import styles from "./SettingsModal.module.css";

interface SettingsModalProps {
  open: boolean;
  onClose: () => void;
}

type SettingsTab = SettingsTabId;

const THEMES: {
  mode: ThemeMode;
  label: string;
  swatches: [string, string, string];
}[] = [
  { mode: "dark", label: "Dark", swatches: ["#0e1116", "#4493f8", "#e6edf3"] },
  {
    mode: "light",
    label: "Light",
    swatches: ["#f6f8fa", "#0969da", "#1f2328"],
  },
  {
    mode: "retro",
    label: "Retro",
    swatches: ["#f2e5bc", "#458588", "#3c3836"],
  },
  {
    mode: "glass-dark",
    label: "Glass dark",
    swatches: [
      "linear-gradient(135deg, #2c5cff, #9b4dff)",
      "#4493f8",
      "#121626",
    ],
  },
  {
    mode: "glass-light",
    label: "Glass light",
    swatches: [
      "linear-gradient(135deg, #ffc9a8, #a9c8ff)",
      "#0a66d6",
      "#1d1d1f",
    ],
  },
];

const FONT_SIZE_MIN = 10;
const FONT_SIZE_MAX = 24;

// Placeholder for the terminal-shell field: the platform default the backend
// falls back to when the field is blank. In WSL-backend mode that is the
// distro's `$SHELL`, as on Unix — except for Windows-drive projects running
// natively (opt-in), whose terminals always open PowerShell.
function defaultShellHint(
  wslActive: boolean,
  nativeDriveProjects: boolean,
): string {
  if (isWindows && !wslActive) return "powershell (default)";
  if (wslActive && nativeDriveProjects) {
    return "$SHELL (default; PowerShell for C:\\ projects)";
  }
  return "$SHELL (default)";
}

/** Checkbox toggle row with label and optional helper text. */
function SettingToggle({
  label,
  help,
  value,
  disabled,
  action,
  onChange,
}: {
  label: string;
  help?: string;
  value: boolean;
  disabled?: boolean;
  /** A control shown before the switch. */
  action?: ReactNode;
  onChange: (v: boolean) => void;
}) {
  return (
    <div className={styles.row}>
      <span className={styles.rowLabel}>
        {label}
        {help && <small className={styles.rowHelp}>{help}</small>}
      </span>
      <span className={styles.clientActions}>
        {action}
        <button
          type="button"
          role="switch"
          aria-checked={value}
          className={styles.toggle}
          data-on={value ? "true" : "false"}
          disabled={disabled}
          onClick={() => onChange(!value)}
          aria-label={label}
        />
      </span>
    </div>
  );
}

/** One external client card: status, install command, Run + Copy buttons. */
function McpClientCard({
  client,
  onClients,
}: {
  client: McpClientInfo;
  onClients: (clients: McpClientInfo[]) => void;
}) {
  const [installing, setInstalling] = useState(false);
  // No CLI: Podium adds itself to the app's config file instead.
  const isApp = client.checkCommand === null;
  const action = isApp ? "Add" : "Run";

  return (
    <div className={styles.clientCard}>
      <div className={styles.clientHeader}>
        <span className={styles.clientName}>{client.displayName}</span>
        <span
          className={styles.clientBadge}
          data-installed={client.installed ? "true" : "false"}
        >
          <span className={styles.clientBadgeDot} aria-hidden />
          {client.installed
            ? "Installed"
            : client.cliAvailable
              ? "Not installed"
              : isApp
                ? "App not found"
                : "CLI not found"}
        </span>
      </div>
      <small className={styles.rowHelp}>
        {client.installed
          ? isApp
            ? "Podium is registered. The app can use Podium's MCP tools and talk to the assistant."
            : "Podium is registered — agents in this client can use Podium's MCP tools."
          : client.cliAvailable
            ? isApp
              ? "Press Add to put this in the app's config file. Your other settings stay."
              : "Run the command below (or press Run) to register Podium."
            : isApp
              ? "Install and open the app first, then register Podium here."
              : "Install the client's CLI first, then register Podium here."}
      </small>
      <div className={styles.clientCommandRow}>
        <code className={styles.clientCommand}>{client.installCommand}</code>
        <div className={styles.clientActions}>
          <button
            type="button"
            disabled={!client.cliAvailable || installing}
            onClick={() => {
              setInstalling(true);
              mcpClientInstall(client.id)
                .then((clients) => {
                  onClients(clients);
                  toastSuccess(`Podium registered with ${client.displayName}`);
                })
                .catch((e) =>
                  toastError(
                    "Failed to register Podium",
                    toIpcError(e).message,
                  ),
                )
                .finally(() => setInstalling(false));
            }}
          >
            {installing ? "Running…" : action}
          </button>
          <button
            type="button"
            aria-label={isApp ? "Copy config" : "Copy install command"}
            title={isApp ? "Copy config" : "Copy install command"}
            onClick={() => {
              navigator.clipboard
                .writeText(client.installCommand)
                .then(() =>
                  toastSuccess(isApp ? "Config copied" : "Command copied"),
                )
                .catch(() => toastError("Failed to copy to clipboard"));
            }}
          >
            <CopyIcon />
          </button>
        </div>
      </div>
      <small className={styles.rowHelp}>
        {isApp ? (
          <>Restart the app to load the change.</>
        ) : (
          <>
            Check with <code>{client.checkCommand}</code>.
          </>
        )}{" "}
        If a stale <code>podium</code> entry exists, {action} replaces it
        automatically.
      </small>
    </div>
  );
}

export function SettingsModal({ open, onClose }: SettingsModalProps) {
  const [tab, setTab] = useState<SettingsTab>("general");
  const [clients, setClients] = useState<McpClientInfo[] | null>(null);
  const requestedTab = useSettingsRequestStore((s) => s.request);
  useEffect(() => {
    if (open && requestedTab) setTab(requestedTab);
  }, [open, requestedTab]);

  // Refresh the client registration snapshot every time the dialog opens.
  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    mcpClientsStatus()
      .then((list) => {
        if (!cancelled) setClients(list);
      })
      .catch(() => {
        if (!cancelled) setClients([]);
      });
    return () => {
      cancelled = true;
    };
  }, [open]);

  return (
    <Modal open={open} title="Settings" onClose={onClose} width={520}>
      {/* Tabs */}
      <div className={styles.tabs} role="tablist" aria-label="Settings tabs">
        {(
          [
            ["general", "General"],
            ["agents", "Agents"],
            ["assistant", "Assistant"],
            ["issues", "Issues"],
            ["mcp", "MCP"],
          ] as [SettingsTab, string][]
        ).map(([id, label]) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            className={styles.tab}
            data-active={tab === id ? "true" : "false"}
            onClick={() => setTab(id)}
          >
            {label}
          </button>
        ))}
      </div>

      {tab === "mcp" ? (
        <section className={styles.section}>
          <h3 className={styles.sectionLabel}>External clients</h3>
          <small className={styles.rowHelp}>
            Register Podium's MCP server so agents in these clients can list
            processes, read output, spawn sibling agents and message the
            assistant.
          </small>
          {clients === null ? (
            <small className={styles.rowHelp}>Checking clients…</small>
          ) : clients.length === 0 ? (
            <small className={styles.rowHelp}>
              Could not probe external clients.
            </small>
          ) : (
            clients.map((client) => (
              <McpClientCard
                key={client.id}
                client={client}
                onClients={setClients}
              />
            ))
          )}
        </section>
      ) : tab === "agents" ? (
        <AgentsTab />
      ) : tab === "assistant" ? (
        <AssistantTab />
      ) : tab === "issues" ? (
        <IssuesTab />
      ) : (
        <GeneralTab />
      )}
    </Modal>
  );
}

/** One scope list: a switch per row, remove, and an add input. */
function ScopeList({
  label,
  addLabel,
  placeholder,
  entries,
  onSave,
}: {
  label: string;
  addLabel: string;
  placeholder: string;
  entries: SweepScopeEntry[];
  onSave: (entries: SweepScopeEntry[]) => void;
}) {
  const [draft, setDraft] = useState("");
  return (
    <div className={styles.field} role="group" aria-label={label}>
      <span className={styles.rowLabel}>{label}</span>
      {entries.map((entry, i) => {
        const name = [entry.id, entry.label].filter(Boolean).join(" ");
        return (
          <SettingToggle
            // Index too: a hand-edited list may repeat an id.
            key={`${entry.id} ${i}`}
            label={name}
            value={entry.enabled !== false}
            onChange={(enabled) =>
              onSave(entries.map((e, j) => (j === i ? { ...e, enabled } : e)))
            }
            action={
              <button
                type="button"
                className="ghost"
                aria-label={`Remove ${name}`}
                onClick={() => onSave(entries.filter((_, j) => j !== i))}
              >
                Remove
              </button>
            }
          />
        );
      })}
      <form
        className={styles.clientCommandRow}
        onSubmit={(e) => {
          e.preventDefault();
          const id = draft.trim();
          if (!id) return;
          if (!entries.some((entry) => entry.id === id)) {
            onSave([...entries, { id }]);
          }
          setDraft("");
        }}
      >
        <input
          aria-label={addLabel}
          placeholder={placeholder}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
        />
        <button type="submit" disabled={!draft.trim()}>
          Add
        </button>
      </form>
    </div>
  );
}

/** In minutes, 0 = off. The backend runs no check more often than every 5. */
const POLLING_INTERVALS = [0, 5, 10, 15, 30, 60];

/**
 * Assistant tab: the same autonomy setting the chat panel's header exposes
 * (both mirror the one persisted value), desktop notifications, and the
 * external-source (Slack/Teams) check's interval and what it reads, and the
 * colleagues whose requests start by themselves.
 */
function AssistantTab() {
  const autonomy = useAssistantStore((s) => s.autonomy);
  const setAutonomy = useAssistantStore((s) => s.setAutonomy);
  const loadAutonomy = useAssistantStore((s) => s.loadAutonomy);
  const proactive = useAssistantStore((s) => s.proactive);
  const setProactivity = useAssistantStore((s) => s.setProactivity);
  const loadProactivity = useAssistantStore((s) => s.loadProactivity);
  const polling = useAssistantStore((s) => s.polling);
  const setPolling = useAssistantStore((s) => s.setPolling);
  const loadPolling = useAssistantStore((s) => s.loadPolling);
  // One stored earlier may be none of the choices.
  const intervals = [
    ...new Set([...POLLING_INTERVALS, polling.intervalMinutes]),
  ].sort((a, b) => a - b);
  const newConversation = useAssistantStore((s) => s.newConversation);
  // Queued or running sub-agents make a reset a question: their results
  // would go to the new conversation, which may not be what the user wants.
  const liveSubagents = useAssistantStore(
    (s) => chatSubagents(s.subagents).filter(isSubagentLive).length,
  );
  const [askKeep, setAskKeep] = useState(false);
  // The question only stands while there is something to keep: once the last
  // one ends (or is stopped from the panel) it is withdrawn, and the next
  // Reset simply resets. Adjusted during render, not in an effect, so the
  // box never shows a count of zero.
  if (askKeep && liveSubagents === 0) setAskKeep(false);

  function reset(stopSubagents: boolean) {
    setAskKeep(false);
    void newConversation(stopSubagents);
  }

  useEffect(() => {
    void loadAutonomy();
    void loadProactivity();
    void loadPolling();
  }, [loadAutonomy, loadProactivity, loadPolling]);

  return (
    <>
      <section className={styles.section}>
        <h3 className={styles.sectionLabel}>Autonomy</h3>
        <small className={styles.rowHelp}>
          How much the assistant may do without asking. Anything it may not do
          on its own shows up as a card to confirm in the chat.
        </small>
        <select
          aria-label="Assistant autonomy"
          value={autonomy}
          onChange={(e) => void setAutonomy(e.target.value as AutonomyMode)}
        >
          {Object.entries(AUTONOMY_LABELS).map(([mode, label]) => (
            <option key={mode} value={mode}>
              {label}
            </option>
          ))}
        </select>
      </section>

      <RulesSection />

      <section className={styles.section}>
        <h3 className={styles.sectionLabel}>Notifications</h3>
        <SettingToggle
          label="Desktop notifications"
          help="Desktop notifications when an agent asks a question, crashes or is ready to review. Does not affect the Slack/Teams check."
          value={proactive}
          onChange={(enabled) => void setProactivity(enabled)}
        />
      </section>

      <section className={styles.section}>
        <h3 className={styles.sectionLabel}>External polling</h3>
        <small className={styles.rowHelp}>
          Only what you list here is checked. Every message that waits for you
          becomes a job. A shorter interval costs more.
        </small>
        <div className={styles.field}>
          <label htmlFor="polling-interval">Check interval</label>
          <select
            id="polling-interval"
            value={polling.intervalMinutes}
            onChange={(e) =>
              void setPolling({
                ...polling,
                intervalMinutes: Number(e.target.value),
              })
            }
          >
            {intervals.map((minutes) => (
              <option key={minutes} value={minutes}>
                {minutes === 0 ? "Off" : `Every ${minutes} minutes`}
              </option>
            ))}
          </select>
        </div>
        <ScopeList
          label="Slack channels"
          addLabel="Add Slack channel"
          placeholder="#release"
          entries={polling.scope.slackChannels}
          onSave={(slackChannels) =>
            void setPolling({
              ...polling,
              scope: { ...polling.scope, slackChannels },
            })
          }
        />
        <ScopeList
          label="Slack direct messages"
          addLabel="Add Slack person"
          placeholder="Jane Doe"
          entries={polling.scope.slackPeople}
          onSave={(slackPeople) =>
            void setPolling({
              ...polling,
              scope: { ...polling.scope, slackPeople },
            })
          }
        />
        <ScopeList
          label="Teams chats or people"
          addLabel="Add Teams chat or person"
          placeholder="Jane Doe"
          entries={polling.scope.teams}
          onSave={(teams) =>
            void setPolling({
              ...polling,
              scope: { ...polling.scope, teams },
            })
          }
        />
      </section>

      <ColleaguesSection />

      <section className={styles.section}>
        <h3 className={styles.sectionLabel}>Conversation</h3>
        <small className={styles.rowHelp}>
          Day to day you stay in the one ongoing session. Resetting starts a
          fresh conversation; your rules are kept.
        </small>
        <button
          type="button"
          onClick={() => (liveSubagents > 0 ? setAskKeep(true) : reset(false))}
        >
          Reset conversation
        </button>
        {askKeep && (
          <div
            className={styles.confirmBox}
            role="group"
            aria-label="Helpers still running"
          >
            <p className={styles.confirmText}>
              {liveSubagents === 1
                ? "A helper is still running or queued."
                : `${liveSubagents} helpers are still running or queued.`}{" "}
              Kept, they report into the new conversation.
            </p>
            <div className={styles.editActions}>
              <button type="button" onClick={() => setAskKeep(false)}>
                Cancel
              </button>
              <button
                type="button"
                className="danger"
                onClick={() => reset(true)}
              >
                Stop them
              </button>
              <button
                type="button"
                className="primary"
                onClick={() => reset(false)}
              >
                Keep running
              </button>
            </div>
          </div>
        )}
      </section>
    </>
  );
}

const SOURCE_LABELS: Record<string, string> = {
  slack: "Slack",
  teams: "Teams",
};

/**
 * The colleagues the user trusts. Only someone who wrote before can be added,
 * by the job they asked for: an id is never typed.
 */
function ColleaguesSection() {
  const [list, setList] = useState<Colleagues | null>(null);
  const [adding, setAdding] = useState("");

  const run = (change: Promise<Colleagues>) =>
    void change
      .then((next) => {
        setList(next);
        setAdding("");
      })
      .catch((e) => toastError(toIpcError(e).message));

  useEffect(() => run(assistantColleaguesGet()), []);

  const { trusted, known } = list ?? { trusted: [], known: [] };
  const picked = known.find((k) => k.job === adding);
  // An id is one of its source; the trusted list writes that in lower case.
  const hasNamesake = (who: { name: string; source: string; id: string }) =>
    [...trusted, ...known].some(
      (o) =>
        looks(o.name) === looks(who.name) &&
        (o.id !== who.id ||
          o.source.toLowerCase() !== who.source.toLowerCase()),
    );
  return (
    <section className={styles.section}>
      <h3 className={styles.sectionLabel}>Colleagues</h3>
      <small className={styles.rowHelp}>
        An agent starts at once on what these colleagues ask, and you are asked
        first for everyone else. Either way it can only read until you allow
        changes on the job.
      </small>
      {trusted.map((c) => {
        const source = SOURCE_LABELS[c.source] ?? c.source;
        return (
          <div
            key={`${c.source} ${c.id}`}
            className={styles.clientCard}
            role="group"
            aria-label={`${c.name} (${source})`}
          >
            <div className={styles.clientHeader}>
              <span className={styles.clientName}>{c.name}</span>
              <span className={styles.clientBadge}>{source}</span>
              <div className={`${styles.clientActions} ${styles.pushRight}`}>
                <button
                  type="button"
                  aria-label={`Remove ${c.name}`}
                  onClick={() => run(assistantColleagueRemove(c.source, c.id))}
                >
                  Remove
                </button>
              </div>
            </div>
            <Whereabouts
              source={c.source}
              conversation={c.conversation}
              person={c.id}
            />
            {hasNamesake(c) && <Namesake />}
            <SettingToggle
              label="Answers go out by themselves"
              help="Only in a direct message, the one where you started trusting them. Short questions go there by themselves too. In a channel or group everything the agent writes waits for you."
              value={c.autoAnswer}
              onChange={(enabled) =>
                run(assistantColleagueAutoAnswer(c.source, c.id, enabled))
              }
            />
          </div>
        );
      })}
      {known.length > 0 ? (
        <form
          className={styles.clientCommandRow}
          onSubmit={(e) => {
            e.preventDefault();
            if (adding) run(assistantColleagueTrust(adding));
          }}
        >
          <select
            aria-label="Colleague who wrote before"
            value={adding}
            onChange={(e) => setAdding(e.target.value)}
          >
            <option value="">Someone who wrote before…</option>
            {known.map((k) => (
              <option key={k.job} value={k.job}>
                {`${k.name} (${[k.source, placeOf(k.source, k.conversation)].filter(Boolean).join(", ")}): ${k.title}`}
              </option>
            ))}
          </select>
          <button type="submit" disabled={!adding}>
            Add
          </button>
          {picked && (
            <div>
              <Whereabouts
                source={picked.source}
                conversation={picked.conversation}
                person={picked.id}
              />
              {hasNamesake(picked) && <Namesake />}
            </div>
          )}
        </form>
      ) : (
        list &&
        trusted.length === 0 && (
          <small className={styles.rowHelp}>
            Nobody has written yet. You can add someone once they have.
          </small>
        )
      )}
      {list && (
        <div className={styles.field}>
          <label htmlFor="on-it-text">When an agent starts, they get</label>
          <input
            id="on-it-text"
            key={list.onItText}
            defaultValue={list.onItText}
            placeholder="Nothing"
            onBlur={(e) => {
              if (e.target.value.trim() !== list.onItText)
                run(assistantOnItTextSet(e.target.value));
            }}
          />
          <small className={styles.rowHelp}>
            Sent to trusted colleagues only, at most once a day in a thread.
            Empty sends nothing.
          </small>
        </div>
      )}
    </section>
  );
}

function Namesake() {
  return (
    <small className={styles.rowHelp}>
      Mind the name: another account has the same one.
    </small>
  );
}

const MERGE_MODES: { value: MergeMode; label: string }[] = [
  { value: "merge", label: "Merge — global args, then project args" },
  { value: "project-overrides", label: "Project overrides global" },
  { value: "global-overrides", label: "Global overrides project" },
];

/** A setup being added (no `id`) or edited in the Issues tab. */
interface IssueSetupDraft {
  id?: string;
  name: string;
  provider: IssueProvider;
  url: string;
  account: string;
  token: string;
  tokenSet: boolean;
}

const PROVIDER_LABELS: Record<IssueProvider, string> = {
  github: "GitHub",
  gitlab: "GitLab (self-hosted)",
};

/**
 * Issues tab: the GitHub/GitLab setups a project's Issues section can pick
 * from. Token fields are never prefilled — the backend only says whether one
 * is stored.
 */
function IssuesTab() {
  const overview = useIssueStore((s) => s.overview);
  const loadOverview = useIssueStore((s) => s.loadOverview);
  const setOverview = useIssueStore((s) => s.setOverview);
  const [draft, setDraft] = useState<IssueSetupDraft | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => void loadOverview(), [loadOverview]);

  const startNew = (provider: IssueProvider) =>
    setDraft({
      provider,
      name: "",
      url: provider === "github" ? "https://github.com" : "",
      account: "",
      token: "",
      tokenSet: false,
    });

  const save = (d: IssueSetupDraft) => {
    setBusy(true);
    issuesSetupSave({
      id: d.id,
      name: d.name,
      provider: d.provider,
      url: d.url,
      account: d.account || undefined,
      // Blank on an edit keeps the stored token.
      token: d.token.trim() ? d.token : undefined,
    })
      .then((o) => {
        setOverview(o);
        setDraft(null);
        toastSuccess("Issue setup saved");
      })
      .catch((e) => toastError(toIpcError(e).message))
      .finally(() => setBusy(false));
  };

  // A blank token deletes the stored one (the backend's rule for `""`). It
  // saves the setup as stored, not the draft: unsaved edits stay unsaved.
  const clearToken = (d: IssueSetupDraft) => {
    const stored = overview?.setups.find((s) => s.id === d.id);
    if (!stored) return;
    setBusy(true);
    issuesSetupSave({
      id: stored.id,
      name: stored.name,
      provider: stored.provider,
      url: stored.url,
      token: "",
    })
      .then((o) => {
        setOverview(o);
        setDraft({ ...d, token: "", tokenSet: false });
        toastSuccess("Token cleared");
      })
      .catch((e) => toastError(toIpcError(e).message))
      .finally(() => setBusy(false));
  };

  const remove = (id: string) =>
    issuesSetupRemove(id)
      .then(setOverview)
      .catch((e) => toastError(toIpcError(e).message));

  const setups = overview?.setups ?? [];

  return (
    <section className={styles.section}>
      <h3 className={styles.sectionLabel}>Issue setups</h3>
      <small className={styles.rowHelp}>
        A project&apos;s Issues section uses the setup picked there, or the
        first one whose host matches its <code>origin</code>. GitHub goes
        through your <code>gh</code> login (optionally a specific account),
        github.com included — every host needs a setup. Self-hosted GitLab needs
        a personal access token with the <code>api</code> scope (moving cards
        and unassigning write to GitLab), kept in the OS keychain — temporary,
        until Connect is on GitHub.
      </small>
      {setups.map((s) => (
        <div key={s.id} className={styles.clientCard}>
          <div className={styles.clientHeader}>
            <span className={styles.clientName}>{s.name}</span>
            <span className={styles.clientBadge}>
              {PROVIDER_LABELS[s.provider]}
            </span>
            <div className={`${styles.clientActions} ${styles.pushRight}`}>
              <button
                type="button"
                onClick={() =>
                  setDraft({
                    ...s,
                    account: s.account ?? "",
                    token: "",
                  })
                }
              >
                Edit
              </button>
              <button
                type="button"
                aria-label={`Remove ${s.name}`}
                onClick={() => void remove(s.id)}
              >
                Remove
              </button>
            </div>
          </div>
          <small className={styles.rowHelp}>
            {s.url}
            {s.provider === "github"
              ? ` · ${s.account ? `gh account ${s.account}` : "active gh account"}`
              : ` · ${s.tokenSet ? "token saved" : "no token"}`}
          </small>
        </div>
      ))}
      {draft ? (
        <form
          className={styles.clientCard}
          onSubmit={(e) => {
            e.preventDefault();
            save(draft);
          }}
        >
          <span className={styles.clientName}>
            {draft.id ? "Edit" : "New"} {PROVIDER_LABELS[draft.provider]} setup
          </span>
          <div className={styles.field}>
            <label htmlFor="issue-setup-name">Name</label>
            <input
              id="issue-setup-name"
              type="text"
              value={draft.name}
              placeholder="Defaults to the host"
              onChange={(e) => setDraft({ ...draft, name: e.target.value })}
            />
          </div>
          <div className={styles.field}>
            <label htmlFor="issue-setup-url">URL</label>
            <input
              id="issue-setup-url"
              type="text"
              value={draft.url}
              placeholder="https://gitlab.example.com (http:// is kept)"
              onChange={(e) => setDraft({ ...draft, url: e.target.value })}
            />
          </div>
          {draft.provider === "github" ? (
            <div className={styles.field}>
              <label htmlFor="issue-setup-account">gh account</label>
              <input
                id="issue-setup-account"
                type="text"
                value={draft.account}
                placeholder="Blank = the active gh account"
                onChange={(e) =>
                  setDraft({ ...draft, account: e.target.value })
                }
              />
            </div>
          ) : (
            <div className={styles.field}>
              <label htmlFor="issue-setup-token">Access token</label>
              <input
                id="issue-setup-token"
                type="password"
                autoComplete="off"
                value={draft.token}
                placeholder={
                  draft.tokenSet ? "Saved — leave blank to keep" : undefined
                }
                onChange={(e) => setDraft({ ...draft, token: e.target.value })}
              />
              {draft.id && draft.tokenSet && (
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => clearToken(draft)}
                >
                  Clear token
                </button>
              )}
            </div>
          )}
          <div className={styles.editActions}>
            <button type="button" onClick={() => setDraft(null)}>
              Cancel
            </button>
            <button type="submit" className="primary" disabled={busy}>
              {busy ? "Saving…" : "Save"}
            </button>
          </div>
        </form>
      ) : (
        <div className={styles.editActions}>
          <button type="button" onClick={() => startNew("github")}>
            Add GitHub setup
          </button>
          <button type="button" onClick={() => startNew("gitlab")}>
            Add GitLab setup
          </button>
        </div>
      )}
    </section>
  );
}

/** Agents tab: per-adapter command + default arguments, plus the merge mode. */
function AgentsTab() {
  const [data, setData] = useState<AgentSettingsDto | null>(null);
  /** Adapter id currently being edited, or `null` for the list view. */
  const [editing, setEditing] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    agentSettingsGet()
      .then((d) => {
        if (!cancelled) setData(d);
      })
      .catch(() => {
        if (!cancelled)
          setData({
            mergeMode: "merge",
            defaultAdapter: "",
            suggestWorktree: true,
            rememberSessions: false,
            removeExitedAfterMinutes: 5,
            adapters: [],
          });
      });
    return () => {
      cancelled = true;
    };
  }, []);

  if (data === null) {
    return (
      <section className={styles.section}>
        <small className={styles.rowHelp}>Loading agents…</small>
      </section>
    );
  }

  const editingAdapter =
    editing !== null ? data.adapters.find((a) => a.id === editing) : undefined;
  if (editingAdapter) {
    return (
      <AgentEditForm
        adapter={editingAdapter}
        onCancel={() => setEditing(null)}
        onSaved={(next) => {
          setData(next);
          setEditing(null);
        }}
      />
    );
  }

  // The built-in fallback when no default is pinned. Kept in sync with the
  // core's DEFAULT_ADAPTER_ID.
  const BUILTIN_DEFAULT = "claude-code";
  const effectiveDefault = data.defaultAdapter || BUILTIN_DEFAULT;

  return (
    <>
      <section className={styles.section}>
        <h3 className={styles.sectionLabel}>Default agent</h3>
        <small className={styles.rowHelp}>
          Which agent a bare spawn (the to-do agent button, or agents spawning
          agents over MCP) uses. A project's <code>podium.yml</code>{" "}
          <code>agents.default_adapter</code> overrides this per project.
        </small>
        <select
          aria-label="Default agent adapter"
          value={effectiveDefault}
          onChange={(e) => {
            const id = e.target.value;
            setData({ ...data, defaultAdapter: id });
            agentSettingsSetDefaultAdapter(id)
              .then(setData)
              .catch((err) =>
                toastError(
                  "Could not save default agent",
                  toIpcError(err).message,
                ),
              );
          }}
        >
          {data.adapters.map((a) => (
            <option key={a.id} value={a.id}>
              {a.displayName}
              {a.available ? "" : " (not installed)"}
            </option>
          ))}
        </select>
      </section>

      <section className={styles.section}>
        <h3 className={styles.sectionLabel}>Argument merge</h3>
        <small className={styles.rowHelp}>
          How global default arguments combine with a project's{" "}
          <code>podium.yml</code> <code>agents.extra_args</code>.
        </small>
        <select
          aria-label="Argument merge mode"
          value={data.mergeMode}
          onChange={(e) => {
            const mode = e.target.value as MergeMode;
            setData({ ...data, mergeMode: mode });
            agentSettingsSetMergeMode(mode)
              .then(setData)
              .catch((err) =>
                toastError(
                  "Could not save merge mode",
                  toIpcError(err).message,
                ),
              );
          }}
        >
          {MERGE_MODES.map((m) => (
            <option key={m.value} value={m.value}>
              {m.label}
            </option>
          ))}
        </select>
      </section>

      <section className={styles.section}>
        <h3 className={styles.sectionLabel}>Worktrees</h3>
        <SettingToggle
          label="Suggest git worktrees"
          help="When on, agents are asked to offer isolated git-worktree checkouts before modifying code."
          value={data.suggestWorktree}
          onChange={(enabled) => {
            setData({ ...data, suggestWorktree: enabled });
            agentSettingsSetSuggestWorktree(enabled)
              .then(setData)
              .catch((err) =>
                toastError(
                  "Could not save worktree setting",
                  toIpcError(err).message,
                ),
              );
          }}
        />
        <SettingToggle
          label="Remember agent sessions"
          help="When on, a running Claude Code agent's conversation resumes automatically the next time its project opens, still owning its to-dos and on the same model (Claude Code only). Turning it off forgets what was remembered."
          value={data.rememberSessions}
          onChange={(enabled) => {
            setData({ ...data, rememberSessions: enabled });
            agentSettingsSetRememberSessions(enabled)
              .then(setData)
              .catch((err) =>
                toastError(
                  "Could not save session memory setting",
                  toIpcError(err).message,
                ),
              );
          }}
        />
      </section>

      <section className={styles.section}>
        <h3 className={styles.sectionLabel}>Exited agents</h3>
        <small className={styles.rowHelp}>
          An agent that finished, crashed or was stopped leaves the list this
          long after its last exit, with its terminal and its to-do links. A
          restart in the meantime keeps it. Terminals and services stay.
        </small>
        <RemoveExitedAfterField
          // Keyed on the saved value so the draft follows it after a save.
          key={data.removeExitedAfterMinutes}
          value={data.removeExitedAfterMinutes}
          onSave={(minutes) => {
            const previous = data;
            setData({ ...data, removeExitedAfterMinutes: minutes });
            agentSettingsSetRemoveExitedAfter(minutes)
              .then(setData)
              .catch((err) => {
                setData(previous);
                toastError(
                  "Could not save the exited-agent setting",
                  toIpcError(err).message,
                );
              });
          }}
        />
      </section>

      <section className={styles.section}>
        <h3 className={styles.sectionLabel}>Agents</h3>
        <small className={styles.rowHelp}>
          Set a command override and default arguments applied whenever an agent
          of this type starts.
        </small>
        {data.adapters.length === 0 ? (
          <small className={styles.rowHelp}>No agent adapters found.</small>
        ) : (
          data.adapters.map((adapter) => (
            <AgentCard
              key={adapter.id}
              adapter={adapter}
              onEdit={() => setEditing(adapter.id)}
            />
          ))
        )}
      </section>
    </>
  );
}

/**
 * Minutes after which an exited agent is removed (0 = never). Saved on blur
 * or Enter, not per keystroke: typing "15" would otherwise save "1" first,
 * and a sweep in between would remove agents exited over a minute ago.
 */
function RemoveExitedAfterField({
  value,
  onSave,
}: {
  value: number;
  onSave: (minutes: number) => void;
}) {
  const [draft, setDraft] = useState(String(value));
  const commit = () => {
    const parsed = Math.floor(Number(draft));
    const minutes = Number.isFinite(parsed)
      ? Math.min(MAX_REMOVE_EXITED_AFTER_MINUTES, Math.max(0, parsed))
      : value;
    setDraft(String(minutes));
    if (minutes !== value) onSave(minutes);
  };
  return (
    <div className={styles.field}>
      <label htmlFor="remove-exited-after">
        Remove exited agents after, in minutes (0 = never)
      </label>
      <input
        id="remove-exited-after"
        type="number"
        min={0}
        max={MAX_REMOVE_EXITED_AFTER_MINUTES}
        step={1}
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => {
          if (e.key === "Enter") commit();
        }}
      />
    </div>
  );
}

/** One adapter card: name, availability, effective command + args, Edit. */
function AgentCard({
  adapter,
  onEdit,
}: {
  adapter: AgentAdapterConfig;
  onEdit: () => void;
}) {
  const command = adapter.command || adapter.binary;
  const preview = [command, ...adapter.defaultArgs].join(" ");
  return (
    <div className={styles.clientCard}>
      <div className={styles.clientHeader}>
        <span className={styles.clientName}>{adapter.displayName}</span>
        <span
          className={styles.clientBadge}
          data-installed={adapter.available ? "true" : "false"}
        >
          <span className={styles.clientBadgeDot} aria-hidden />
          {adapter.available ? "Installed" : "CLI not found"}
        </span>
      </div>
      <div className={styles.clientCommandRow}>
        <code className={styles.clientCommand}>{preview}</code>
        <div className={styles.clientActions}>
          <button type="button" onClick={onEdit}>
            Edit
          </button>
        </div>
      </div>
    </div>
  );
}

/** Inline edit panel for one adapter's command override + default arguments. */
function AgentEditForm({
  adapter,
  onCancel,
  onSaved,
}: {
  adapter: AgentAdapterConfig;
  onCancel: () => void;
  onSaved: (next: AgentSettingsDto) => void;
}) {
  const [command, setCommand] = useState(adapter.command);
  const [argsText, setArgsText] = useState(adapter.defaultArgs.join(" "));
  const [busy, setBusy] = useState(false);

  const save = () => {
    setBusy(true);
    // Split on whitespace; the core trims and drops empties too.
    const args = argsText.split(/\s+/).filter(Boolean);
    agentSettingsSetAdapter(adapter.id, command, args)
      .then((next) => {
        toastSuccess(`${adapter.displayName} settings saved`);
        onSaved(next);
      })
      .catch((e) => {
        toastError("Could not save agent settings", toIpcError(e).message);
        setBusy(false);
      });
  };

  return (
    <form
      className={styles.section}
      onSubmit={(e) => {
        e.preventDefault();
        save();
      }}
    >
      <h3 className={styles.sectionLabel}>Edit {adapter.displayName}</h3>
      <div className={styles.field}>
        <label htmlFor="agent-command">Command</label>
        <input
          id="agent-command"
          type="text"
          value={command}
          placeholder={adapter.binary}
          onChange={(e) => setCommand(e.target.value)}
        />
        <small className={styles.rowHelp}>
          Leave blank to use the default (<code>{adapter.binary}</code>).
        </small>
      </div>
      <div className={styles.field}>
        <label htmlFor="agent-args">Default arguments</label>
        <input
          id="agent-args"
          type="text"
          value={argsText}
          placeholder="--model opus --permission-mode plan"
          onChange={(e) => setArgsText(e.target.value)}
        />
        <small className={styles.rowHelp}>
          Space-separated flags applied when a session starts.
        </small>
      </div>
      <div className={styles.editActions}>
        <button type="button" onClick={onCancel}>
          Cancel
        </button>
        <button type="submit" className="primary" disabled={busy}>
          {busy ? "Saving…" : "Save"}
        </button>
      </div>
    </form>
  );
}

/** Max size for a custom notification sound (kept small — it lives in localStorage). */
const MAX_SOUND_BYTES = 1024 * 1024;

/** Notifications section: sound toggle + optional custom sound file. */
function NotificationsSettings() {
  const settings = useSettingsStore();
  const { sound, soundName } = settings.notifications;
  const fileInput = useRef<HTMLInputElement>(null);

  const onPick = (file: File) => {
    if (file.size > MAX_SOUND_BYTES) {
      toastError("Sound too large", "Pick an audio file under 1 MB.");
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      settings.set("notifications", {
        soundDataUrl: String(reader.result),
        soundName: file.name,
      });
      toastSuccess(`Notification sound set: ${file.name}`);
    };
    reader.onerror = () => toastError("Could not read the sound file");
    reader.readAsDataURL(file);
  };

  return (
    <section className={styles.section}>
      <h3 className={styles.sectionLabel}>Notifications</h3>
      <SettingToggle
        label="Play sound"
        help="Play a sound when an agent needs your input."
        value={sound}
        onChange={(v) => settings.set("notifications", { sound: v })}
      />
      <div className={styles.row}>
        <span className={styles.rowLabel}>
          Custom sound
          <small className={styles.rowHelp}>
            {soundName ? soundName : "Built-in beep. Choose your own (< 1 MB)."}
          </small>
        </span>
        <div className={styles.clientActions}>
          <input
            ref={fileInput}
            type="file"
            accept="audio/*"
            hidden
            onChange={(e) => {
              const file = e.target.files?.[0];
              if (file) onPick(file);
              e.target.value = ""; // allow re-picking the same file
            }}
          />
          <button type="button" onClick={() => playNotifySound()}>
            Test
          </button>
          <button type="button" onClick={() => fileInput.current?.click()}>
            Choose…
          </button>
          {soundName && (
            <button
              type="button"
              onClick={() =>
                settings.set("notifications", {
                  soundDataUrl: "",
                  soundName: "",
                })
              }
            >
              Reset
            </button>
          )}
        </div>
      </div>
    </section>
  );
}

function GeneralTab() {
  const mode = useThemeStore((s) => s.mode);
  const setTheme = useThemeStore((s) => s.setTheme);
  const viewMode = useLayoutStore((s) => s.mode);
  const setViewMode = useLayoutStore((s) => s.setMode);
  const settings = useSettingsStore();
  const fontSize = settings.terminal.fontSize;
  // Fetched once here for both the shell hint and the Backend section.
  const backend = useBackendSettings();
  const wslActive = (backend.saved?.activeWslDistro ?? "") !== "";
  const nativeDrives = backend.saved?.activeNativeDriveProjects ?? false;

  return (
    <>
      {/* Appearance */}
      <section className={styles.section}>
        <h3 className={styles.sectionLabel}>Appearance</h3>
        <div className={styles.themeOptions}>
          {THEMES.map(({ mode: m, label, swatches }) => (
            <button
              key={m}
              type="button"
              className={`${styles.themeOption} ${mode === m ? styles.active : ""}`}
              onClick={() => setTheme(m)}
              aria-pressed={mode === m}
            >
              <span className={styles.swatch}>
                {swatches.map((color, i) => (
                  <span
                    key={i}
                    className={styles.swatchSegment}
                    style={{ background: color }}
                  />
                ))}
              </span>
              <span className={styles.themeLabel}>{label}</span>
              {mode === m && (
                <span className={styles.check} aria-hidden>
                  <CheckIcon />
                </span>
              )}
            </button>
          ))}
        </div>
        <div className={styles.row}>
          <span className={styles.rowLabel}>View</span>
          <div className={styles.viewOptions}>
            {(
              [
                ["project", "Project mode"],
                ["floor", "Floor mode"],
              ] as const
            ).map(([m, label]) => (
              <button
                key={m}
                type="button"
                className={`${styles.viewOption} ${viewMode === m ? styles.active : ""}`}
                onClick={() => setViewMode(m)}
                aria-pressed={viewMode === m}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
        <SettingToggle
          label="Reduce motion"
          help="Disable app animations. Your OS reduced-motion preference still applies regardless."
          value={settings.appearance.reduceMotion}
          onChange={(v) => settings.set("appearance", { reduceMotion: v })}
        />
      </section>

      {/* Terminal */}
      <section className={styles.section}>
        <h3 className={styles.sectionLabel}>Terminal</h3>
        <div className={styles.row}>
          <span className={styles.rowLabel}>
            Font size
            <small className={styles.rowHelp}>
              Applies to all terminal views.
            </small>
          </span>
          <div className={styles.stepper}>
            <button
              type="button"
              aria-label="Decrease font size"
              disabled={fontSize <= FONT_SIZE_MIN}
              onClick={() =>
                settings.set("terminal", { fontSize: fontSize - 1 })
              }
            >
              <MinusIcon size={14} />
            </button>
            <span className={styles.stepperValue}>{fontSize} px</span>
            <button
              type="button"
              aria-label="Increase font size"
              disabled={fontSize >= FONT_SIZE_MAX}
              onClick={() =>
                settings.set("terminal", { fontSize: fontSize + 1 })
              }
            >
              <AddIcon size={14} />
            </button>
          </div>
        </div>
        <div className={styles.field}>
          <label htmlFor="terminal-shell">Shell</label>
          <input
            id="terminal-shell"
            type="text"
            value={settings.terminal.shell}
            placeholder={defaultShellHint(wslActive, nativeDrives)}
            onChange={(e) =>
              settings.set("terminal", { shell: e.target.value })
            }
          />
          <small className={styles.rowHelp}>
            Command new terminals launch. Leave blank for the system default
            (your login shell on macOS/Linux and in WSL mode, PowerShell on
            Windows). Examples: <code>pwsh</code>, <code>cmd</code>,{" "}
            <code>bash</code>, <code>wsl</code>. In WSL mode it is not applied
            to Windows-drive projects that run natively — those open PowerShell.
          </small>
        </div>
      </section>

      {isWindows && (
        <BackendSettings
          saved={backend.saved}
          loadError={backend.loadError}
          onSaved={backend.setSaved}
        />
      )}

      <NotificationsSettings />
    </>
  );
}

/** The backend settings (Windows only — `null` elsewhere and until loaded). */
function useBackendSettings() {
  const [saved, setSaved] = useState<BackendSettingsDto | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  useEffect(() => {
    if (!isWindows) return;
    let cancelled = false;
    backendSettingsGet()
      .then((d) => {
        if (!cancelled) setSaved(d);
      })
      .catch((e) => {
        if (!cancelled) setLoadError(toIpcError(e).message);
      });
    return () => {
      cancelled = true;
    };
  }, []);
  return { saved, setSaved, loadError };
}

/**
 * Windows only: run everything Podium executes inside a WSL distro. Read once
 * at startup, so a saved change shows a restart hint until the next launch.
 */
function BackendSettings({
  saved,
  loadError,
  onSaved,
}: {
  saved: BackendSettingsDto | null;
  loadError: string | null;
  onSaved: (d: BackendSettingsDto) => void;
}) {
  const [draft, setDraft] = useState("");
  const [saveError, setSaveError] = useState<string | null>(null);
  const error = saveError ?? loadError;

  // Follow the stored value: once loaded, and normalized after a save.
  useEffect(() => {
    if (saved) setDraft(saved.wslDistro);
  }, [saved]);

  const save = () => {
    if (!saved || draft.trim() === saved.wslDistro) return;
    backendSettingsSetWslDistro(draft)
      .then((d) => {
        onSaved(d);
        setSaveError(null);
      })
      .catch((e) => setSaveError(toIpcError(e).message));
  };

  const restartNeeded =
    saved !== null &&
    (saved.wslDistro !== saved.activeWslDistro ||
      (saved.wslDistro !== "" &&
        saved.nativeDriveProjects !== saved.activeNativeDriveProjects));

  const setNativeDrives = (enabled: boolean) => {
    backendSettingsSetNativeDriveProjects(enabled)
      .then((d) => {
        onSaved(d);
        setSaveError(null);
      })
      .catch((e) => setSaveError(toIpcError(e).message));
  };

  return (
    <section className={styles.section}>
      <h3 className={styles.sectionLabel}>Backend</h3>
      <div className={styles.field}>
        <label htmlFor="backend-wsl-distro">WSL distro</label>
        <input
          id="backend-wsl-distro"
          type="text"
          value={draft}
          placeholder="Windows (default)"
          disabled={saved === null}
          onChange={(e) => setDraft(e.target.value)}
          onBlur={save}
          onKeyDown={(e) => {
            if (e.key === "Enter") save();
          }}
        />
        <small className={styles.rowHelp}>
          Run services, terminals, agents and git inside this WSL distro (e.g.{" "}
          <code>Ubuntu</code>). Leave blank to run natively on Windows. Takes
          effect after restarting Podium.
        </small>
      </div>
      {draft.trim() !== "" && (
        <SettingToggle
          label="Run Windows-drive projects natively"
          help="Projects on a drive (C:\…) use Windows tools — cmd.exe, Windows git and agent CLIs — instead of running in the distro via /mnt/c. Projects inside the distro (\\wsl.localhost\…) are unaffected. Takes effect after restarting Podium."
          value={saved?.nativeDriveProjects ?? false}
          onChange={setNativeDrives}
        />
      )}
      <div className={styles.field}>
        {restartNeeded && (
          <small className={styles.rowHelp} role="status">
            Restart Podium to apply this change.
          </small>
        )}
        {error && (
          <small className={styles.rowHelp} role="alert">
            {error}
          </small>
        )}
      </div>
    </section>
  );
}
