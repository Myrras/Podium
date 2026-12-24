import { act, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { useKeepFocus } from "./useKeepFocus";

function Surface({ row }: { row: boolean }) {
  const [ref] = useKeepFocus();
  return (
    <div ref={ref} data-testid="surface" tabIndex={-1}>
      {row && <button>row</button>}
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
});
