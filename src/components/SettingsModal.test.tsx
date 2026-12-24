import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  onTestFinished,
  vi,
} from "vitest";

import type {
  AgentSettingsDto,
  BackendSettingsDto,
  McpClientInfo,
} from "../ipc/types";

// Platform flags, flippable per test: the WSL backend field is Windows-only.
const platform = vi.hoisted(() => ({ isWindows: false }));
vi.mock("../lib/platform", () => ({
  get isWindows() {
    return platform.isWindows;
  },
  isMac: false,
}));

function backend(
  overrides: Partial<BackendSettingsDto> = {},
): BackendSettingsDto {
  return {
    wslDistro: "",
    activeWslDistro: "",
    nativeDriveProjects: false,
    activeNativeDriveProjects: false,
    ...overrides,
  };
}
let backendDto: BackendSettingsDto = backend();

// The settings modal reaches the backend only through the Tauri invoke bridge,
// which jsdom lacks — route every command by name to a canned response.
const sampleIssues = {
  setups: [
    {
      id: "s1",
      name: "Work GitLab",
      provider: "gitlab",
      url: "http://git.example.test",
      tokenSet: true,
    },
  ],
  projects: {},
};

const sampleDto: AgentSettingsDto = {
  mergeMode: "merge",
  defaultAdapter: "",
  suggestWorktree: true,
  rememberSessions: false,
  removeExitedAfterMinutes: 5,
  adapters: [
    {
      id: "claude-code",
      displayName: "Claude Code",
      available: true,
      binary: "claude",
      command: "",
      defaultArgs: [],
    },
    {
      id: "auggie",
      displayName: "Auggie",
      available: true,
      binary: "auggie",
      command: "",
      defaultArgs: [],
    },
  ],
};

const sampleClients: McpClientInfo[] = [
  {
    id: "claude-code",
    displayName: "Claude Code",
    cliAvailable: true,
    installed: true,
    installCommand:
      "claude mcp add --scope user --transport stdio podium -- /App/Podium mcp-bridge",
    checkCommand: "claude mcp list",
  },
  {
    id: "auggie",
    displayName: "Auggie",
    cliAvailable: true,
    installed: false,
    installCommand:
      "auggie mcp add podium --command /App/Podium --args mcp-bridge --replace",
    checkCommand: "auggie mcp list",
  },
  {
    id: "claude-desktop",
    displayName: "Claude desktop app",
    cliAvailable: true,
    installed: false,
    installCommand:
      '{"mcpServers":{"podium":{"command":"/App/Podium","args":["mcp-bridge"]}}}',
    checkCommand: null,
  },
];

let pollingInterval = 10;

const ada = {
  source: "slack",
  id: "U01",
  name: "Ada",
  conversation: "D1",
  autoAnswer: false,
};
const sampleColleagues = {
  trusted: [ada],
  known: [
    {
      job: "job-7",
      source: "Teams",
      id: "8:orgid:7",
      conversation: "19:ab@thread.v2",
      name: "Grace",
      title: "Sample export",
    },
  ],
  onItText: "On it.",
};

const invoke = vi.fn((cmd: string, args?: unknown) => {
  switch (cmd) {
    case "mcp_clients_status":
      return Promise.resolve(sampleClients);
    case "mcp_client_install":
      return Promise.resolve(sampleClients);
    case "agent_settings_get":
    case "agent_settings_set_adapter":
    case "agent_settings_set_default_adapter":
    case "agent_settings_set_merge_mode":
    case "agent_settings_set_suggest_worktree":
    case "agent_settings_set_remember_sessions":
      return Promise.resolve(sampleDto);
    case "agent_settings_set_remove_exited_after":
      return Promise.resolve({
        ...sampleDto,
        removeExitedAfterMinutes: (args as { minutes: number }).minutes,
      });
    case "issues_settings_get":
    case "issues_setup_save":
    case "issues_setup_remove":
      return Promise.resolve(sampleIssues);
    case "rules_list":
      return Promise.resolve({ rules: [] });
    case "assistant_autonomy_get":
      return Promise.resolve("confirm-destructive");
    case "assistant_autonomy_set":
      return Promise.resolve((args as { mode: string }).mode);
    case "assistant_proactivity_get":
      return Promise.resolve(true);
    case "assistant_proactivity_set":
      return Promise.resolve((args as { enabled: boolean }).enabled);
    case "assistant_polling_get":
      return Promise.resolve({
        intervalMinutes: pollingInterval,
        scope: {
          slackChannels: [],
          slackPeople: [{ id: "U0456DEF", label: "Dana" }],
          teams: [],
        },
      });
    case "assistant_colleagues_get":
      return Promise.resolve(sampleColleagues);
    case "assistant_colleague_auto_answer":
      return Promise.resolve({
        ...sampleColleagues,
        trusted: [{ ...ada, autoAnswer: true }],
      });
    case "assistant_colleague_trust":
    case "assistant_colleague_remove":
      return Promise.resolve({ trusted: [], known: [], onItText: "" });
    case "assistant_on_it_text_set":
      return Promise.resolve({
        ...sampleColleagues,
        onItText: (args as { text: string }).text,
      });
    case "assistant_polling_set":
      return Promise.resolve(args);
    case "backend_settings_get":
      return Promise.resolve(backendDto);
    case "backend_settings_set_wsl_distro":
      if ((args as { distro: string | null }).distro === "Ubunto") {
        return Promise.reject({
          kind: "invalidInput",
          message: 'WSL distro "Ubunto" is not installed (installed: Ubuntu)',
        });
      }
      backendDto = {
        ...backendDto,
        wslDistro: (args as { distro: string | null }).distro ?? "",
      };
      return Promise.resolve(backendDto);
    case "backend_settings_set_native_drive_projects":
      backendDto = {
        ...backendDto,
        nativeDriveProjects: (args as { enabled: boolean }).enabled,
      };
      return Promise.resolve(backendDto);
    default:
      return Promise.resolve(null);
  }
});

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: unknown) => invoke(cmd, args),
  Channel: class {
    onmessage: (message: unknown) => void = () => undefined;
  },
}));

// SettingsModal transitively imports the notify helper; keep its Tauri plugins
// inert under jsdom.
vi.mock("@tauri-apps/plugin-notification", () => ({
  isPermissionGranted: () => Promise.resolve(false),
  requestPermission: () => Promise.resolve("denied"),
  sendNotification: () => undefined,
}));
vi.mock("@tauri-apps/plugin-log", () => ({
  error: () => Promise.resolve(),
  warn: () => Promise.resolve(),
}));

import { useAssistantStore } from "../state/assistantStore";
import { useIssueStore } from "../state/issueStore";
import { useLayoutStore } from "../state/layoutStore";
import { SettingsModal } from "./SettingsModal";
import { useSettingsStore } from "../state/settingsStore";

async function openAgentsTab() {
  render(<SettingsModal open onClose={() => undefined} />);
  fireEvent.click(screen.getByRole("tab", { name: "Agents" }));
  // Wait for the tab to finish loading (unique heading; "Claude Code" now
  // appears both as a card and as a Default-agent option).
  return screen.findByText("Argument merge");
}

describe("SettingsModal — Agents tab", () => {
  beforeEach(() => {
    invoke.mockClear();
  });

  it("shows an adapter card with its default command", async () => {
    await openAgentsTab();
    expect(invoke).toHaveBeenCalledWith("agent_settings_get", undefined);
    // With no override, the card previews the built-in binary.
    expect(screen.getByText("claude")).toBeInTheDocument();
  });

  it("saves an override with parsed default arguments", async () => {
    await openAgentsTab();
    // Two adapter cards now; edit the first (Claude Code).
    fireEvent.click(screen.getAllByRole("button", { name: "Edit" })[0]);

    fireEvent.change(screen.getByLabelText("Default arguments"), {
      target: { value: "  --model   opus  " },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("agent_settings_set_adapter", {
        adapterId: "claude-code",
        command: null,
        defaultArgs: ["--model", "opus"],
      }),
    );
  });

  it("persists the default agent when changed", async () => {
    await openAgentsTab();
    fireEvent.change(screen.getByLabelText("Default agent adapter"), {
      target: { value: "auggie" },
    });

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith(
        "agent_settings_set_default_adapter",
        { adapterId: "auggie" },
      ),
    );
  });

  it("persists the merge mode when changed", async () => {
    await openAgentsTab();
    fireEvent.change(screen.getByLabelText("Argument merge mode"), {
      target: { value: "project-overrides" },
    });

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("agent_settings_set_merge_mode", {
        mode: "project-overrides",
      }),
    );
  });

  it("persists the suggest-worktree toggle when flipped", async () => {
    await openAgentsTab();
    const toggle = screen.getByRole("switch", {
      name: "Suggest git worktrees",
    });
    expect(toggle).toHaveAttribute("aria-checked", "true"); // default on

    fireEvent.click(toggle);

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith(
        "agent_settings_set_suggest_worktree",
        { enabled: false },
      ),
    );
  });

  it("persists the remember-sessions toggle when flipped", async () => {
    await openAgentsTab();
    const toggle = screen.getByRole("switch", {
      name: "Remember agent sessions",
    });
    expect(toggle).toHaveAttribute("aria-checked", "false"); // default off

    fireEvent.click(toggle);

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith(
        "agent_settings_set_remember_sessions",
        { enabled: true },
      ),
    );
  });

  it("shows the exited-agent removal delay and saves it on blur, not per keystroke", async () => {
    await openAgentsTab();
    const field = screen.getByLabelText(
      "Remove exited agents after, in minutes (0 = never)",
    );
    expect(field).toHaveValue(5); // default

    fireEvent.change(field, { target: { value: "1" } });
    fireEvent.change(field, { target: { value: "15" } });
    expect(invoke).not.toHaveBeenCalledWith(
      "agent_settings_set_remove_exited_after",
      expect.anything(),
    );

    fireEvent.blur(field);
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith(
        "agent_settings_set_remove_exited_after",
        { minutes: 15 },
      ),
    );
    expect(
      invoke.mock.calls.filter(
        ([cmd]) => cmd === "agent_settings_set_remove_exited_after",
      ),
    ).toHaveLength(1);
    // The saved value comes back from the backend and stays in the field.
    await waitFor(() =>
      expect(
        screen.getByLabelText(
          "Remove exited agents after, in minutes (0 = never)",
        ),
      ).toHaveValue(15),
    );
  });

  it("saves 0 (never) on Enter and clamps to the bounds", async () => {
    await openAgentsTab();
    const field = screen.getByLabelText(
      "Remove exited agents after, in minutes (0 = never)",
    );

    fireEvent.change(field, { target: { value: "0" } });
    fireEvent.keyDown(field, { key: "Enter" });
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith(
        "agent_settings_set_remove_exited_after",
        { minutes: 0 },
      ),
    );

    const again = screen.getByLabelText(
      "Remove exited agents after, in minutes (0 = never)",
    );
    fireEvent.change(again, { target: { value: "99999" } });
    fireEvent.blur(again);
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith(
        "agent_settings_set_remove_exited_after",
        { minutes: 1440 },
      ),
    );
  });

  it("leaves an unchanged value unsaved", async () => {
    await openAgentsTab();
    const field = screen.getByLabelText(
      "Remove exited agents after, in minutes (0 = never)",
    );
    fireEvent.blur(field);
    expect(invoke).not.toHaveBeenCalledWith(
      "agent_settings_set_remove_exited_after",
      expect.anything(),
    );
  });
});

const SCOPE = {
  slackChannels: [],
  slackPeople: [{ id: "U0456DEF", label: "Dana" }],
  teams: [],
};

describe("SettingsModal — Assistant tab", () => {
  beforeEach(() => {
    invoke.mockClear();
    useAssistantStore.setState({ subagents: [] });
  });

  it("saves the autonomy mode and the proactivity toggle", async () => {
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Assistant" }));

    const autonomy = await screen.findByLabelText("Assistant autonomy");
    fireEvent.change(autonomy, { target: { value: "propose-all" } });
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("assistant_autonomy_set", {
        mode: "propose-all",
      }),
    );

    const toggle = screen.getByRole("switch", {
      name: "Desktop notifications",
    });
    expect(toggle).toHaveAttribute("aria-checked", "true"); // default on
    fireEvent.click(toggle);
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("assistant_proactivity_set", {
        enabled: false,
      }),
    );
  });

  it("shows the polling interval, with no source switches, and saves it", async () => {
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Assistant" }));

    const interval = await screen.findByLabelText("Check interval");
    expect(interval).toHaveValue("10");
    const choices = [...interval.querySelectorAll("option")];
    expect(choices.map((o) => o.textContent)).toEqual([
      "Off",
      ...[5, 10, 15, 30, 60].map((n) => `Every ${n} minutes`),
    ]);
    for (const name of ["Slack", "Teams", "Direct messages"]) {
      expect(screen.queryByRole("switch", { name })).toBeNull();
    }

    fireEvent.change(interval, { target: { value: "30" } });
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("assistant_polling_set", {
        intervalMinutes: 30,
        scope: SCOPE,
      }),
    );
  });

  it("keeps showing an interval that is none of the choices", async () => {
    pollingInterval = 7;
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Assistant" }));
    await waitFor(() =>
      expect(screen.getByLabelText("Check interval")).toHaveDisplayValue(
        "Every 7 minutes",
      ),
    );
    pollingInterval = 10;
  });

  it.each([
    ["Add Slack channel", "slackChannels", "#release"],
    ["Add Slack person", "slackPeople", "Jane Doe"],
    ["Add Teams chat or person", "teams", "Release crew"],
  ])("%s: adds, switches off and removes", async (label, key, value) => {
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Assistant" }));
    // A stored entry with id and name still shows.
    await screen.findByRole("switch", { name: "U0456DEF Dana" });
    const before = key === "slackPeople" ? SCOPE.slackPeople : [];
    const saved = (entries: unknown[]) =>
      waitFor(() =>
        expect(invoke).toHaveBeenCalledWith("assistant_polling_set", {
          intervalMinutes: 10,
          scope: { ...SCOPE, [key]: [...before, ...entries] },
        }),
      );

    const input = screen.getByLabelText(label);
    fireEvent.change(input, { target: { value: ` ${value} ` } });
    fireEvent.submit(input.closest("form")!);
    await saved([{ id: value }]);
    expect(input).toHaveValue("");

    const row = await screen.findByRole("switch", { name: value });
    expect(row).toHaveAttribute("aria-checked", "true");
    fireEvent.click(row);
    await saved([{ id: value, enabled: false }]);
    await waitFor(() => expect(row).toHaveAttribute("aria-checked", "false"));

    fireEvent.click(screen.getByRole("button", { name: `Remove ${value}` }));
    await saved([]);
  });

  it("resets the conversation from the settings tab", async () => {
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Assistant" }));

    fireEvent.click(
      await screen.findByRole("button", { name: "Reset conversation" }),
    );
    // No sub-agents running: nothing to ask.
    expect(
      screen.queryByRole("group", { name: "Helpers still running" }),
    ).toBeNull();
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("assistant_new_conversation", {
        stopSubagents: false,
      }),
    );
  });

  it("shows the trusted colleagues and changes them", async () => {
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Assistant" }));
    const card = await screen.findByRole("group", { name: "Ada (Slack)" });
    const toggle = within(card).getByRole("switch", {
      name: "Answers go out by themselves",
    });
    expect(toggle).toHaveAttribute("aria-checked", "false"); // default off
    fireEvent.click(toggle);
    await waitFor(() => expect(toggle).toHaveAttribute("aria-checked", "true"));
    expect(invoke).toHaveBeenCalledWith("assistant_colleague_auto_answer", {
      source: "slack",
      id: "U01",
      enabled: true,
    });

    fireEvent.click(within(card).getByRole("button", { name: "Remove Ada" }));
    await screen.findByText(/Nobody has written yet/);
    expect(invoke).toHaveBeenCalledWith("assistant_colleague_remove", {
      source: "slack",
      id: "U01",
    });
  });

  it("shows where colleagues write by id, and warns of a name that is taken", async () => {
    const grace = sampleColleagues.known[0]!;
    const taken = { ...grace, job: "job-8", name: "ＡDA", id: "8" };
    const base = invoke.getMockImplementation()!;
    onTestFinished(() => void invoke.mockImplementation(base));
    invoke.mockImplementation((cmd, args) =>
      cmd === "assistant_colleagues_get"
        ? Promise.resolve({ ...sampleColleagues, known: [grace, taken] })
        : base(cmd, args),
    );
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Assistant" }));
    const card = await screen.findByRole("group", { name: "Ada (Slack)" });
    expect(card).toHaveTextContent(
      "Slack · direct message · person U01 · conversation D1",
    );
    expect(card).toHaveTextContent("Mind the name");
    const pick = screen.getByLabelText("Colleague who wrote before");
    const form = pick.closest("form")!;
    fireEvent.change(pick, { target: { value: "job-7" } });
    expect(form).toHaveTextContent(
      "Teams · group chat · person 8:orgid:7 · conversation 19:ab@thread.v2",
    );
    expect(form).not.toHaveTextContent("Mind the name");
    fireEvent.change(pick, { target: { value: "job-8" } });
    expect(form).toHaveTextContent("Mind the name");
  });

  it("stores what colleagues read when an agent starts, once it changed", async () => {
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Assistant" }));
    const field = await screen.findByLabelText(
      "When an agent starts, they get",
    );
    expect(field).toHaveValue("On it.");
    const sets = () =>
      invoke.mock.calls.filter(([cmd]) => cmd === "assistant_on_it_text_set");
    fireEvent.blur(field);
    expect(sets()).toEqual([]);
    fireEvent.change(field, { target: { value: "" } });
    fireEvent.blur(field);
    await waitFor(() =>
      expect(sets()).toEqual([["assistant_on_it_text_set", { text: "" }]]),
    );
  });

  it("offers only colleagues who wrote before, with nowhere to type an id", async () => {
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Assistant" }));
    const pick = await screen.findByLabelText("Colleague who wrote before");
    expect([...pick.querySelectorAll("option")].map((o) => o.value)).toEqual([
      "",
      "job-7",
    ]);
    const form = pick.closest("form")!;
    expect(form.querySelector("input")).toBeNull();
    const add = within(form).getByRole("button", { name: "Add" });
    expect(add).toBeDisabled();
    fireEvent.change(pick, { target: { value: "job-7" } });
    fireEvent.click(add);
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("assistant_colleague_trust", {
        job: "job-7",
      }),
    );
  });

  it("resets at once when only a job has a sub-agent, which goes on", async () => {
    useAssistantStore.setState({
      subagents: [
        {
          id: "sub-1",
          name: "Ticket check",
          kind: "lookup",
          task: "Ticket check",
          phase: "running",
          status: { state: "running", pid: 7, since: "2026-01-01T10:00:00Z" },
          createdAt: "2026-01-01T10:00:00Z",
          startedAt: "2026-01-01T10:00:00Z",
          endedAt: null,
          expiresAt: null,
          result: null,
          error: null,
          question: null,
          job: "job-1",
        },
      ],
    });
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Assistant" }));
    fireEvent.click(
      await screen.findByRole("button", { name: "Reset conversation" }),
    );
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("assistant_new_conversation", {
        stopSubagents: false,
      }),
    );
  });

  describe("with sub-agents still running", () => {
    beforeEach(() => {
      useAssistantStore.setState({
        subagents: [
          {
            id: "sub-1",
            name: "Ticket check",
            kind: "lookup",
            task: "Ticket check",
            phase: "running",
            status: { state: "running", pid: 7, since: "2026-01-01T10:00:00Z" },
            createdAt: "2026-01-01T10:00:00Z",
            startedAt: "2026-01-01T10:00:00Z",
            endedAt: null,
            expiresAt: null,
            result: null,
            error: null,
            question: null,
            job: null,
          },
          {
            id: "sub-2",
            name: "Repo sweep",
            kind: "full",
            task: "Repo sweep",
            phase: "queued",
            status: { state: "notStarted" },
            createdAt: "2026-01-01T10:00:00Z",
            startedAt: null,
            endedAt: null,
            expiresAt: null,
            result: null,
            error: null,
            question: null,
            job: null,
          },
        ],
      });
    });

    async function askReset() {
      render(<SettingsModal open onClose={() => undefined} />);
      fireEvent.click(screen.getByRole("tab", { name: "Assistant" }));
      fireEvent.click(
        await screen.findByRole("button", { name: "Reset conversation" }),
      );
      const question = screen.getByRole("group", {
        name: "Helpers still running",
      });
      expect(question).toHaveTextContent(
        "2 helpers are still running or queued.",
      );
      // Nothing is reset before the user picks.
      expect(invoke).not.toHaveBeenCalledWith(
        "assistant_new_conversation",
        expect.anything(),
      );
    }

    it("keeps them running", async () => {
      await askReset();
      fireEvent.click(screen.getByRole("button", { name: "Keep running" }));
      await waitFor(() =>
        expect(invoke).toHaveBeenCalledWith("assistant_new_conversation", {
          stopSubagents: false,
        }),
      );
      expect(
        screen.queryByRole("group", { name: "Helpers still running" }),
      ).toBeNull();
    });

    it("stops them", async () => {
      await askReset();
      fireEvent.click(screen.getByRole("button", { name: "Stop them" }));
      await waitFor(() =>
        expect(invoke).toHaveBeenCalledWith("assistant_new_conversation", {
          stopSubagents: true,
        }),
      );
    });

    it("withdraws the question once no sub-agent is live any more", async () => {
      await askReset();
      act(() => {
        const ended = useAssistantStore
          .getState()
          .subagents.map((s) => ({ ...s, phase: "done" as const }));
        useAssistantStore.setState({ subagents: ended });
      });
      expect(
        screen.queryByRole("group", { name: "Helpers still running" }),
      ).toBeNull();
      expect(invoke).not.toHaveBeenCalledWith(
        "assistant_new_conversation",
        expect.anything(),
      );
      // The next reset just resets.
      fireEvent.click(
        screen.getByRole("button", { name: "Reset conversation" }),
      );
      await waitFor(() =>
        expect(invoke).toHaveBeenCalledWith("assistant_new_conversation", {
          stopSubagents: false,
        }),
      );
    });

    it("cancels without resetting", async () => {
      await askReset();
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
      expect(
        screen.queryByRole("group", { name: "Helpers still running" }),
      ).toBeNull();
      expect(invoke).not.toHaveBeenCalledWith(
        "assistant_new_conversation",
        expect.anything(),
      );
    });
  });
});

describe("SettingsModal — Issues tab", () => {
  beforeEach(() => {
    invoke.mockClear();
    useIssueStore.setState({ overview: null, byProject: {} });
  });

  async function openIssuesTab() {
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "Issues" }));
    return screen.findByText("Work GitLab");
  }

  it("lists setups without ever rendering a token", async () => {
    await openIssuesTab();
    expect(
      screen.getByText(/http:\/\/git\.example\.test · token saved/),
    ).toBeTruthy();
    expect(document.querySelector('input[type="password"]')).toBeNull();
  });

  it("edits a setup, keeping the token when left blank", async () => {
    await openIssuesTab();
    fireEvent.click(screen.getByText("Edit"));
    const token = screen.getByLabelText("Access token");
    expect(token).toHaveAttribute("type", "password");
    expect(token).toHaveValue("");
    fireEvent.click(screen.getByText("Save"));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("issues_setup_save", {
        id: "s1",
        name: "Work GitLab",
        provider: "gitlab",
        url: "http://git.example.test",
        account: undefined,
        token: undefined,
      }),
    );
  });

  it("adds a GitHub setup with a gh account", async () => {
    await openIssuesTab();
    fireEvent.click(screen.getByText("Add GitHub setup"));
    expect(screen.getByLabelText("URL")).toHaveValue("https://github.com");
    expect(screen.queryByLabelText("Access token")).toBeNull();
    fireEvent.change(screen.getByLabelText("Name"), {
      target: { value: "Personal" },
    });
    fireEvent.change(screen.getByLabelText("gh account"), {
      target: { value: "octo-fictional" },
    });
    fireEvent.click(screen.getByText("Save"));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("issues_setup_save", {
        id: undefined,
        name: "Personal",
        provider: "github",
        url: "https://github.com",
        account: "octo-fictional",
        token: undefined,
      }),
    );
  });

  it("clears a GitLab setup's stored token", async () => {
    await openIssuesTab();
    fireEvent.click(screen.getByText("Edit"));
    // An unsaved edit is not saved along with the clear.
    fireEvent.change(screen.getByLabelText("Name"), {
      target: { value: "Unsaved name" },
    });
    fireEvent.click(screen.getByText("Clear token"));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("issues_setup_save", {
        id: "s1",
        name: "Work GitLab",
        provider: "gitlab",
        url: "http://git.example.test",
        token: "",
      }),
    );
  });

  it("removes a setup", async () => {
    await openIssuesTab();
    fireEvent.click(screen.getByLabelText("Remove Work GitLab"));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("issues_setup_remove", { id: "s1" }),
    );
  });
});

describe("SettingsModal — General tab", () => {
  it("switches the view mode in the layout store", () => {
    useLayoutStore.setState({ mode: "project" });
    render(<SettingsModal open onClose={() => undefined} />);
    expect(
      screen.getByRole("button", { name: "Project mode" }),
    ).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(screen.getByRole("button", { name: "Floor mode" }));
    expect(useLayoutStore.getState().mode).toBe("floor");
  });

  it("persists the preferred terminal shell", () => {
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.change(screen.getByLabelText("Shell"), {
      target: { value: "pwsh" },
    });
    expect(useSettingsStore.getState().terminal.shell).toBe("pwsh");
  });
});

describe("SettingsModal — General tab, WSL backend", () => {
  beforeEach(() => {
    invoke.mockClear();
    backendDto = backend();
  });
  afterEach(() => {
    platform.isWindows = false;
  });

  it("fetches the backend settings once for the whole tab", async () => {
    platform.isWindows = true;
    render(<SettingsModal open onClose={() => undefined} />);
    const input = await screen.findByLabelText("WSL distro");
    await waitFor(() => expect(input).not.toBeDisabled());
    expect(
      invoke.mock.calls.filter(([cmd]) => cmd === "backend_settings_get"),
    ).toHaveLength(1);
  });

  it("is hidden off Windows", () => {
    render(<SettingsModal open onClose={() => undefined} />);
    expect(screen.queryByLabelText("WSL distro")).toBeNull();
    expect(invoke).not.toHaveBeenCalledWith("backend_settings_get", undefined);
  });

  it("hints the distro's $SHELL as the terminal default in WSL mode", async () => {
    platform.isWindows = true;
    backendDto = backend({ wslDistro: "Ubuntu", activeWslDistro: "Ubuntu" });
    render(<SettingsModal open onClose={() => undefined} />);
    await waitFor(() =>
      expect(screen.getByLabelText("Shell")).toHaveAttribute(
        "placeholder",
        "$SHELL (default)",
      ),
    );
  });

  it("hints PowerShell for Windows-drive projects when they run natively", async () => {
    platform.isWindows = true;
    backendDto = backend({
      wslDistro: "Ubuntu",
      activeWslDistro: "Ubuntu",
      nativeDriveProjects: true,
      activeNativeDriveProjects: true,
    });
    render(<SettingsModal open onClose={() => undefined} />);
    await waitFor(() =>
      expect(screen.getByLabelText("Shell")).toHaveAttribute(
        "placeholder",
        "$SHELL (default; PowerShell for C:\\ projects)",
      ),
    );
  });

  it("offers the native Windows-drive opt-in only with a distro, off by default", async () => {
    platform.isWindows = true;
    render(<SettingsModal open onClose={() => undefined} />);
    const input = await screen.findByLabelText("WSL distro");
    await waitFor(() => expect(input).not.toBeDisabled());
    const label = "Run Windows-drive projects natively";
    expect(screen.queryByRole("switch", { name: label })).toBeNull();

    fireEvent.change(input, { target: { value: "Ubuntu" } });
    const toggle = screen.getByRole("switch", { name: label });
    expect(toggle).toHaveAttribute("aria-checked", "false");
  });

  it("saves the native Windows-drive opt-in and asks for a restart", async () => {
    platform.isWindows = true;
    backendDto = backend({ wslDistro: "Ubuntu", activeWslDistro: "Ubuntu" });
    render(<SettingsModal open onClose={() => undefined} />);
    const toggle = await screen.findByRole("switch", {
      name: "Run Windows-drive projects natively",
    });
    fireEvent.click(toggle);
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith(
        "backend_settings_set_native_drive_projects",
        { enabled: true },
      ),
    );
    await waitFor(() => expect(toggle).toHaveAttribute("aria-checked", "true"));
    expect(
      screen.getByText("Restart Podium to apply this change."),
    ).toBeInTheDocument();
  });

  it("hints PowerShell as the terminal default on native Windows", async () => {
    platform.isWindows = true;
    render(<SettingsModal open onClose={() => undefined} />);
    await screen.findByLabelText("WSL distro");
    expect(screen.getByLabelText("Shell")).toHaveAttribute(
      "placeholder",
      "powershell (default)",
    );
  });

  it("saves the distro on Windows and asks for a restart", async () => {
    platform.isWindows = true;
    render(<SettingsModal open onClose={() => undefined} />);
    const input = await screen.findByLabelText("WSL distro");
    await waitFor(() => expect(input).not.toBeDisabled());
    fireEvent.change(input, { target: { value: " Ubuntu " } });
    fireEvent.blur(input);
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("backend_settings_set_wsl_distro", {
        distro: "Ubuntu",
      }),
    );
    expect(
      await screen.findByText("Restart Podium to apply this change."),
    ).toBeInTheDocument();
  });

  it("shows why a distro that is not installed was refused", async () => {
    platform.isWindows = true;
    render(<SettingsModal open onClose={() => undefined} />);
    const input = await screen.findByLabelText("WSL distro");
    await waitFor(() => expect(input).not.toBeDisabled());
    fireEvent.change(input, { target: { value: "Ubunto" } });
    fireEvent.blur(input);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      'WSL distro "Ubunto" is not installed (installed: Ubuntu)',
    );
    expect(
      screen.queryByText("Restart Podium to apply this change."),
    ).toBeNull();
  });
});

describe("SettingsModal — MCP tab", () => {
  beforeEach(() => {
    invoke.mockClear();
  });

  it("lists the external clients with per-client check commands", async () => {
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "MCP" }));

    expect(await screen.findByText("Claude Code")).toBeInTheDocument();
    expect(screen.getByText("Auggie")).toBeInTheDocument();
    // The hint shows each client's own list command.
    expect(screen.getByText("claude mcp list")).toBeInTheDocument();
    expect(screen.getByText("auggie mcp list")).toBeInTheDocument();
  });

  it("adds Podium to the Claude desktop app, which has no CLI", async () => {
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "MCP" }));

    expect(await screen.findByText("Claude desktop app")).toBeInTheDocument();
    expect(
      screen.getByText(/Restart the app to load the change/),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Add" }));

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("mcp_client_install", {
        clientId: "claude-desktop",
      }),
    );
  });

  it("registers the Auggie bridge when its Run is pressed", async () => {
    render(<SettingsModal open onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "MCP" }));
    await screen.findByText("Auggie");

    // Cards render in list order; the second Run button is Auggie's.
    fireEvent.click(screen.getAllByRole("button", { name: "Run" })[1]);

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("mcp_client_install", {
        clientId: "auggie",
      }),
    );
  });
});

describe("SettingsModal — Notifications", () => {
  beforeEach(() => localStorage.clear());

  it("toggles the sound setting and persists it", () => {
    render(<SettingsModal open onClose={() => undefined} />);
    const toggle = screen.getByRole("switch", { name: "Play sound" });
    expect(toggle).toHaveAttribute("aria-checked", "true"); // default on

    fireEvent.click(toggle);

    expect(toggle).toHaveAttribute("aria-checked", "false");
    const saved = JSON.parse(localStorage.getItem("podium.settings") ?? "{}");
    expect(saved.notifications.sound).toBe(false);
  });
});
