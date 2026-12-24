import { act, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { useKeepFocus } from "./useKeepFocus";

function Surface({ row, extra }: { row: boolean; extra?: boolean }) {
  const [ref] = useKeepFocus();
  return (
    <div ref={ref} data-testid="surface" tabIndex={-1}>
      {row && <button>row</button>}
      {extra && <span />}
    </div>
  );
}

describe("useKeepFocus", () => {
  it("leaves focus alone once it moved outside the surface", async () => {
    const outside = document.createElement("button");
    document.body.append(outside);
    const { rerender } = render(<Surface row />);
    screen.getByText("row").focus();
    outside.focus();
    outside.blur();
    await act(async () => rerender(<Surface row={false} />));
    expect(document.body).toHaveFocus();
    outside.remove();
  });

  it("leaves focus on <body> after the user moved away from a mounted element", async () => {
    const { rerender } = render(<Surface row />);
    screen.getByText("row").focus();
    await act(async () => screen.getByText("row").blur());
    await act(async () => rerender(<Surface row extra />));
    expect(document.body).toHaveFocus();
  });

  // Guard: passes without the focusout listener too.
  it("takes focus back when the focused element is removed", async () => {
    const { rerender } = render(<Surface row />);
    screen.getByText("row").focus();
    await act(async () => rerender(<Surface row={false} />));
    expect(screen.getByTestId("surface")).toHaveFocus();
  });

  // Guard against deciding inside the focusout handler itself.
  it("takes focus back when focusout precedes the removal (Chromium)", async () => {
    render(<Surface row />);
    const row = screen.getByText("row");
    row.focus();
    await act(async () => {
      row.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
      row.remove();
    });
    expect(screen.getByTestId("surface")).toHaveFocus();
  });
});
