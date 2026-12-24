import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import type { DeskModel, RoomModel } from "../../lib/floor/types";
import { job } from "../jobs/testJobs";
import { JobLinks } from "./JobLinks";

const desk = (id: string, ...linked: string[]): DeskModel => ({
  process: null,
  job: job({ id, title: `Job ${id}`, linked }),
});
const draw = (desks: DeskModel[]) =>
  render(
    <JobLinks
      room={{ desks, rect: { x: 0, y: 0, w: 680, h: 460 } } as RoomModel}
    />,
  );

describe("JobLinks", () => {
  it("draws one named line per linked pair of the room", () => {
    // d's other job is in another room.
    draw([
      desk("a", "b", "e"),
      desk("b", "a"),
      desk("c"),
      desk("d", "z"),
      desk("e", "a"),
    ]);
    const lines = screen.getAllByRole("img");
    expect(lines.map((l) => l.getAttribute("aria-label"))).toEqual([
      "Job a works in the same files as Job b",
      "Job a works in the same files as Job e",
    ]);
    // Straight between neighbours; around the desks to the next row.
    expect(lines[0].getAttribute("d")).toBe("M123 135H207");
    expect(lines[1].getAttribute("d")).toBe("M123 135H165V265H85V277");
  });

  it("draws nothing without links", () => {
    const { container } = draw([desk("a"), desk("b")]);
    expect(container).toBeEmptyDOMElement();
  });
});
