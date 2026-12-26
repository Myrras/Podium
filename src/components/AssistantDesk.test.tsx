import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { AssistantDesk } from "./AssistantDesk";

const pose = (c: HTMLElement) => c.querySelector("[data-pose]")!;

describe("AssistantDesk", () => {
  it.each([
    ["idle", "Idle", "still"],
    ["reading", "Checking Slack & Teams", "typing"],
    ["off", "Off", "still"],
  ] as const)("%s", (state, line, p) => {
    const { container } = render(<AssistantDesk state={state} />);
    expect(screen.getByText(line)).toBeInTheDocument();
    expect(pose(container)).toHaveAttribute("data-pose", p);
    expect(pose(container)).toHaveAttribute("data-state", state);
  });

  it("holds letters and works its hands only while reading", () => {
    const { container, rerender } = render(<AssistantDesk state="reading" />);
    expect(
      screen.getByRole("img", { name: "Checking Slack and Teams" }),
    ).toBeInTheDocument();
    expect(container.querySelector('[data-state="working"]')).not.toBeNull();
    rerender(<AssistantDesk state="idle" />);
    expect(screen.queryByRole("img")).toBeNull();
  });

  it("leaves the state line to the host with hideLine", () => {
    render(<AssistantDesk state="off" hideLine />);
    expect(screen.queryByText("Off")).toBeNull();
  });
});
