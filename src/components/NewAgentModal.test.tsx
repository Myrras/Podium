import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

// The modal talks to the IPC command layer directly (adaptersList /
// agentSettingsGet), so mock it rather than the raw Tauri bridge.
vi.mock("../ipc/commands", () => ({
  adaptersList: vi.fn(),
  agentSettingsGet: vi.fn(),
  toIpcError: (e: unknown) => ({
    kind: "io",
    message: e instanceof Error ? e.message : String(e),
  }),
}));

vi.mock("../state/toastStore", () => ({ toastError: vi.fn() }));

import type {
  AdapterInfo,
  AgentSettingsDto,
  AgentSpawnOptions,
} from "../ipc/types";
import { adaptersList, agentSettingsGet } from "../ipc/commands";
import { useProcessStore } from "../state/processStore";
import { useProjectStore } from "../state/projectStore";
import { NewAgentModal } from "./NewAgentModal";

const adaptersListMock = vi.mocked(adaptersList);
const agentSettingsGetMock = vi.mocked(agentSettingsGet);

const initialProcess = useProcessStore.getState();
const initialProjects = useProjectStore.getState();

const PROJECT = "proj-1";

const ADAPTERS: AdapterInfo[] = [
  {
    id: "claude-code",
    displayName: "Claude Code",
    binary: "claude",
    available: true,
  },
];

const SETTINGS: AgentSettingsDto = {
  mergeMode: "merge",
  defaultAdapter: "claude-code",
  suggestWorktree: true,
  rememberSessions: false,
  removeExitedAfterMinutes: 5,
  adapters: [],
};

function seedSpawn() {
  const spawnAgent = vi.fn((_projectId: string, _options: AgentSpawnOptions) =>
    Promise.resolve({
      id: "proc-1",
      projectId: PROJECT,
      name: "claude",
      kind: { kind: "agent" as const, adapter: "claude-code" },
      status: {
        state: "running" as const,
        pid: 1,
        since: "2026-07-14T00:00:00Z",
      },
      restartPolicy: "never" as const,
      command: "claude",
      worktree: null,
      color: null,
      viewing: false,
    }),
  );
  useProcessStore.setState({ ...initialProcess, spawnAgent }, true);
  return { spawnAgent };
}

describe("NewAgentModal worktree checkbox", () => {
  beforeEach(() => {
    useProcessStore.setState(initialProcess, true);
    useProjectStore.setState(initialProjects, true);
    adaptersListMock.mockResolvedValue(ADAPTERS);
    agentSettingsGetMock.mockResolvedValue(SETTINGS);
  });

  it("probes adapters on the project's own backend", async () => {
    seedSpawn();
    render(
      <NewAgentModal open projectId={PROJECT} onClose={() => undefined} />,
    );
    await screen.findByText("Claude Code");
    expect(adaptersListMock).toHaveBeenCalledWith(PROJECT);
  });

  it("passes worktree: true when the checkbox is ticked", async () => {
    const { spawnAgent } = seedSpawn();
    render(
      <NewAgentModal open projectId={PROJECT} onClose={() => undefined} />,
    );
    await screen.findByText("Claude Code");

    fireEvent.click(screen.getByLabelText("Work in a git worktree"));
    fireEvent.click(screen.getByRole("button", { name: "Start agent" }));

    await waitFor(() =>
      expect(spawnAgent).toHaveBeenCalledWith(
        PROJECT,
        expect.objectContaining({ worktree: true }),
      ),
    );
  });

  it("passes worktree: false when the checkbox is left unticked", async () => {
    // Explicit, so the core does not fall back to the project's default.
    const { spawnAgent } = seedSpawn();
    render(
      <NewAgentModal open projectId={PROJECT} onClose={() => undefined} />,
    );
    await screen.findByText("Claude Code");

    fireEvent.click(screen.getByRole("button", { name: "Start agent" }));

    await waitFor(() => expect(spawnAgent).toHaveBeenCalled());
    const options = spawnAgent.mock.calls[0][1];
    expect(options.worktree).toBe(false);
  });

  it("starts ticked, with the project's dir, when its podium.yml says so", async () => {
    useProjectStore.setState(
      {
        ...initialProjects,
        projects: [
          {
            id: PROJECT,
            name: "Fictional shop",
            root: "/repo",
            iconInitials: "FS",
            configError: null,
            renamed: false,
            sections: {
              todos: true,
              terminals: true,
              worktrees: true,
              scratchpads: true,
              issues: true,
            },
            color: null,
            nativeInWslMode: false,
            worktreeByDefault: true,
            worktreeDir: ".worktrees",
            worktreeBranchPrefix: "issue/",
            worktreeOnRemove: null,
          },
        ],
      },
      true,
    );
    const { spawnAgent } = seedSpawn();
    render(
      <NewAgentModal open projectId={PROJECT} onClose={() => undefined} />,
    );
    await screen.findByText("Claude Code");

    expect(screen.getByLabelText("Work in a git worktree")).toBeChecked();
    expect(screen.getByText(/under \.worktrees itself/)).toBeInTheDocument();
    expect(screen.getByText(/issue\/<name> branch/)).toBeInTheDocument();

    // Unticking it still opts out.
    fireEvent.click(screen.getByLabelText("Work in a git worktree"));
    fireEvent.click(screen.getByRole("button", { name: "Start agent" }));
    await waitFor(() => expect(spawnAgent).toHaveBeenCalled());
    expect(spawnAgent.mock.calls[0][1].worktree).toBe(false);
  });

  it("passes an explicit worktree name and keeps it optional", async () => {
    const { spawnAgent } = seedSpawn();
    render(
      <NewAgentModal
        open
        projectId={PROJECT}
        todoIds={["t1", "t2"]}
        onClose={() => undefined}
      />,
    );
    await screen.findByText("Claude Code");

    // No name field until the checkbox is ticked.
    expect(screen.queryByLabelText("Worktree name")).toBeNull();
    fireEvent.click(screen.getByLabelText("Work in a git worktree"));

    // The name is optional — the agent picks one when blank — so Start stays
    // enabled even with several to-dos.
    const nameInput = screen.getByLabelText("Worktree name");
    expect(screen.getByRole("button", { name: "Start agent" })).toBeEnabled();

    fireEvent.change(nameInput, { target: { value: "auth-refactor" } });
    fireEvent.click(screen.getByRole("button", { name: "Start agent" }));

    await waitFor(() =>
      expect(spawnAgent).toHaveBeenCalledWith(
        PROJECT,
        expect.objectContaining({
          worktree: true,
          worktreeName: "auth-refactor",
        }),
      ),
    );
  });

  it("seeds the args field from settings and passes edits per session", async () => {
    agentSettingsGetMock.mockResolvedValue({
      ...SETTINGS,
      adapters: [
        {
          id: "claude-code",
          displayName: "Claude Code",
          available: true,
          binary: "claude",
          command: "",
          defaultArgs: ["--model", "opus"],
        },
      ],
    });
    const { spawnAgent } = seedSpawn();
    render(
      <NewAgentModal open projectId={PROJECT} onClose={() => undefined} />,
    );
    await screen.findByText("Claude Code");

    // Seeded from the adapter's default args.
    const argsInput =
      await screen.findByLabelText<HTMLInputElement>("Arguments");
    await waitFor(() => expect(argsInput.value).toBe("--model opus"));

    // Edit for this session and spawn.
    fireEvent.change(argsInput, { target: { value: "--model haiku" } });
    fireEvent.click(screen.getByRole("button", { name: "Start agent" }));

    await waitFor(() =>
      expect(spawnAgent).toHaveBeenCalledWith(
        PROJECT,
        expect.objectContaining({ args: ["--model", "haiku"] }),
      ),
    );
  });
});

describe("NewAgentModal keyboard shortcut", () => {
  beforeEach(() => {
    useProcessStore.setState(initialProcess, true);
    useProjectStore.setState(initialProjects, true);
    adaptersListMock.mockResolvedValue(ADAPTERS);
    agentSettingsGetMock.mockResolvedValue(SETTINGS);
  });

  async function renderAndFocusPrompt() {
    const { spawnAgent } = seedSpawn();
    render(
      <NewAgentModal open projectId={PROJECT} onClose={() => undefined} />,
    );
    await screen.findByText("Claude Code");
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Start agent" })).toBeEnabled(),
    );
    return {
      spawnAgent,
      prompt: screen.getByLabelText("Initial prompt (optional)"),
    };
  }

  it("starts the agent with Cmd+Enter in the prompt", async () => {
    const { spawnAgent, prompt } = await renderAndFocusPrompt();
    fireEvent.keyDown(prompt, { key: "Enter", metaKey: true });
    await waitFor(() => expect(spawnAgent).toHaveBeenCalledTimes(1));
  });

  it("starts the agent with Ctrl+Enter in the prompt", async () => {
    const { spawnAgent, prompt } = await renderAndFocusPrompt();
    fireEvent.keyDown(prompt, { key: "Enter", ctrlKey: true });
    await waitFor(() => expect(spawnAgent).toHaveBeenCalledTimes(1));
  });

  it("does not start the agent on plain Enter in the prompt", async () => {
    const { spawnAgent, prompt } = await renderAndFocusPrompt();
    fireEvent.keyDown(prompt, { key: "Enter" });
    expect(spawnAgent).not.toHaveBeenCalled();
  });
});
