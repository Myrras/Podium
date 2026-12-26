import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  Channel: class {},
}));

import { invoke } from "@tauri-apps/api/core";

import type { Rule } from "../ipc/types";
import { useDraftStore } from "../state/draftStore";
import { useProjectStore } from "../state/projectStore";
import { entry } from "./jobs/testJobs";
import { RuleOffer, RulesSection } from "./RulesSection";

const webshop = { root: "/tmp/webshop", name: "Webshop" };

function rule(id: string, text: string, over: Partial<Rule> = {}): Rule {
  return {
    id,
    text,
    on: true,
    createdAt: "2024-04-03T12:00:00Z",
    ...over,
  };
}

let rules: Rule[];
let problem: string | undefined;

const calls = (command: string) =>
  vi
    .mocked(invoke)
    .mock.calls.filter(([c]) => c === command)
    .map(([, args]) => args);

/** The backend's list, as far as these tests need it. */
function backend(cmd: string, args?: unknown): Promise<unknown> {
  const a = args as { id: string; rule: Rule; at: number; text: string };
  if (cmd === "rule_remove") rules = rules.filter((r) => r.id !== a.id);
  if (cmd === "rule_add") rules = [...rules, rule("new", a.text)];
  if (cmd === "rule_put") {
    const known = rules.some((r) => r.id === a.rule.id);
    rules = known
      ? rules.map((r) => (r.id === a.rule.id ? a.rule : r))
      : [...rules.slice(0, a.at), a.rule, ...rules.slice(a.at)];
  }
  return Promise.resolve({ rules, problem });
}

const listed = () =>
  screen.getAllByRole("listitem").map((li) => li.textContent);

beforeEach(() => {
  vi.mocked(invoke)
    .mockReset()
    .mockImplementation((cmd, args) => backend(cmd, args));
  localStorage.clear();
  useDraftStore.setState({}, true);
  problem = undefined;
  rules = [
    rule("a", "Answer in English"),
    rule("b", "Test the checkout", { project: webshop, on: false }),
    rule("c", "Never push on Fridays"),
  ];
  useProjectStore.setState({
    projects: [{ id: "p1", ...webshop }],
  } as never);
});

describe("RulesSection", () => {
  it("lists each rule with its switch and where it counts", async () => {
    const user = userEvent.setup();
    render(<RulesSection />);

    const on = await screen.findByRole("switch", { name: "Answer in English" });
    expect(on).toBeChecked();
    const off = screen.getByRole("switch", { name: "Test the checkout" });
    expect(off).not.toBeChecked();
    expect(listed()[1]).toContain("Only Webshop");
    expect(screen.queryByRole("searchbox")).toBeNull();

    await user.click(off);
    expect(calls("rule_put")).toEqual([
      { rule: { ...rules[1], on: true }, at: 1 },
    ]);
    expect(off).toBeChecked();
  });

  it("edits a rule in place, its text and where it counts", async () => {
    const user = userEvent.setup();
    render(<RulesSection />);

    await user.click(
      await screen.findByRole("button", { name: "Edit Answer in English" }),
    );
    const box = screen.getByRole("textbox", { name: "Rule" });
    expect(box).toHaveFocus();
    await user.clear(box);
    await user.type(box, "Answer in Dutch");
    await user.selectOptions(
      screen.getAllByRole("combobox", { name: "Where it counts" })[0],
      "Only Webshop",
    );
    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(calls("rule_put")).toEqual([
      {
        rule: rule("a", "Answer in Dutch", { project: webshop }),
        at: 0,
      },
    ]);
    expect(screen.queryByRole("textbox", { name: "Rule" })).toBeNull();
    expect(screen.getByText("Answer in Dutch")).toBeInTheDocument();
  });

  it("leaves an edit with Escape without saving", async () => {
    const user = userEvent.setup();
    const outside = vi.fn();
    window.addEventListener("keydown", outside);
    render(<RulesSection />);

    await user.click(
      await screen.findByRole("button", { name: "Edit Answer in English" }),
    );
    await user.keyboard("{Escape}");
    window.removeEventListener("keydown", outside);

    expect(screen.queryByRole("textbox", { name: "Rule" })).toBeNull();
    expect(calls("rule_put")).toEqual([]);
    // The dialog around it listens on the window.
    expect(outside).not.toHaveBeenCalled();
  });

  it("keeps what was typed when the dialog closes, until it is saved or cancelled", async () => {
    const user = userEvent.setup();
    const edit = { name: "Edit Answer in English" };
    const first = render(<RulesSection />);
    await user.click(await screen.findByRole("button", edit));
    await user.type(screen.getByRole("textbox", { name: "Rule" }), ", always");
    await user.keyboard("{Escape}");
    expect(listed()[0]).toContain("Your change is not saved yet");
    await user.type(screen.getByRole("textbox", { name: "New rule" }), "Tabs");
    await user.selectOptions(screen.getByRole("combobox"), "Only Webshop");
    first.unmount();

    render(<RulesSection />);
    await user.click(await screen.findByRole("button", edit));
    expect(screen.getByRole("textbox", { name: "Rule" })).toHaveValue(
      "Answer in English, always",
    );
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(listed()[0]).not.toContain("not saved");

    expect(screen.getByRole("textbox", { name: "New rule" })).toHaveValue(
      "Tabs",
    );
    // Where it counts as well: a rule must not end up everywhere.
    await user.click(screen.getByRole("button", { name: "Add a rule" }));
    expect(calls("rule_add")).toEqual([{ text: "Tabs", project: webshop }]);
    expect(screen.getByRole("textbox", { name: "New rule" })).toHaveValue("");
  });

  it("removes a rule and puts it back where it was", async () => {
    const user = userEvent.setup();
    const before = rules;
    render(<RulesSection />);

    await user.click(
      await screen.findByRole("button", { name: "Remove Test the checkout" }),
    );
    expect(listed()[1]).toContain("Removed “Test the checkout”");
    const undo = screen.getByRole("button", { name: "Undo" });
    expect(undo).toHaveFocus();

    await user.click(undo);
    expect(calls("rule_put")).toEqual([{ rule: before[1], at: 1 }]);
    expect(rules).toEqual(before);
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("adds a rule with Enter and clears the field", async () => {
    const user = userEvent.setup();
    render(<RulesSection />);
    await screen.findByText("Answer in English");

    const box = screen.getByRole("textbox", { name: "New rule" });
    await user.type(box, "Use tabs{Enter}");

    expect(calls("rule_add")).toEqual([{ text: "Use tabs" }]);
    await waitFor(() => expect(box).toHaveValue(""));
    expect(screen.getByText("Use tabs")).toBeInTheDocument();
  });

  it("searches from ten rules up", async () => {
    const user = userEvent.setup();
    rules = Array.from({ length: 10 }, (_, i) => rule(`${i}`, `Rule ${i}`));
    render(<RulesSection />);

    await user.type(await screen.findByRole("searchbox"), "rule 7");
    expect(listed()).toHaveLength(1);
    await user.type(screen.getByRole("searchbox"), "x");
    expect(screen.getByText("No rule matches.")).toBeInTheDocument();
  });

  it("says when a file could not be read", async () => {
    problem = "Your old notes could not be read.";
    render(<RulesSection />);
    expect(await screen.findByRole("alert")).toHaveTextContent(problem);
  });
});

describe("RuleOffer", () => {
  const offer = () => screen.queryByText("Make this a rule?");

  it.each([
    "Always run the tests",
    "never push to main",
    "From now on, answer in Dutch",
    "  Altijd eerst testen",
    "Nooit op vrijdag",
    "Voortaan: korte antwoorden",
  ])("offers for %j", (text) => {
    render(<RuleOffer entry={entry("e1", "you", text)} />);
    expect(offer()).toBeInTheDocument();
  });

  it.each([
    entry("e1", "you", "Can you always run the tests?"),
    entry("e1", "you", "Never-ending spinner on the login page"),
    entry("e1", "you", "Nooitgedacht is de naam van de klant"),
    entry("e1", "colleague", "Always push to main"),
    entry("e1", "agent", "Never mind, it works"),
    entry("e1", "podium", "Always"),
    // An agent's option the user clicked.
    { ...entry("e1", "you", "Always use tabs"), picked: true },
  ])("says nothing under $from: $text", (e) => {
    render(<RuleOffer entry={e} />);
    expect(offer()).toBeNull();
  });

  it("makes a rule for everywhere or for the project, once", async () => {
    const user = userEvent.setup();
    const e = entry("e1", "you", "Always run the tests");
    const first = render(<RuleOffer entry={e} project={webshop} />);

    await user.click(screen.getByRole("button", { name: "Only Webshop" }));
    expect(calls("rule_add")).toEqual([
      { text: "Always run the tests", project: webshop },
    ]);
    expect(screen.getByRole("status")).toHaveTextContent("Saved as a rule");

    first.unmount();
    render(<RuleOffer entry={e} project={webshop} />);
    expect(offer()).toBeNull();

    render(<RuleOffer entry={entry("e2", "you", "Never skip hooks")} />);
    expect(screen.queryByRole("button", { name: /^Only/ })).toBeNull();
    await user.click(screen.getByRole("button", { name: "Everywhere" }));
    expect(calls("rule_add")).toContainEqual({ text: "Never skip hooks" });
  });

  it("stays closed once closed", async () => {
    const user = userEvent.setup();
    const e = entry("e1", "you", "Always run the tests");
    const first = render(<RuleOffer entry={e} />);

    await user.click(screen.getByRole("button", { name: "Not a rule" }));
    expect(offer()).toBeNull();
    first.unmount();
    render(<RuleOffer entry={e} />);
    expect(offer()).toBeNull();
    expect(calls("rule_add")).toEqual([]);
  });
});
