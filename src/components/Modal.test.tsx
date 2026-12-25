import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { Modal } from "./Modal";

describe("Modal", () => {
  it("renders outside its parent so clipped ancestors can't cut it off", () => {
    const { container } = render(
      <div style={{ overflow: "hidden" }}>
        <Modal open title="Hello" onClose={() => {}}>
          body
        </Modal>
      </div>,
    );
    const dialog = screen.getByRole("dialog", { name: "Hello" });
    expect(container.contains(dialog)).toBe(false);
    expect(document.body.contains(dialog)).toBe(true);
  });

  /** A focused opener, then a dialog that opens over it (as Settings does). */
  function opened(onClose = () => {}) {
    const opener = document.createElement("button");
    const other = document.createElement("input");
    document.body.append(opener, other);
    const view = (open: boolean) => (
      <Modal open={open} title="Hello" onClose={onClose}>
        <input aria-label="field" />
      </Modal>
    );
    const { rerender, unmount } = render(view(false));
    opener.focus();
    rerender(view(true));
    return { opener, other, unmount, close: () => rerender(view(false)) };
  }

  it("gives focus back to the opener when it closes", () => {
    const { opener, close } = opened();
    screen.getByLabelText("field").focus();
    close();
    expect(opener).toHaveFocus();
  });

  it("closes with Esc after leaving the field, so one that saves then does", () => {
    const steps: string[] = [];
    render(
      <Modal open title="Hello" onClose={() => steps.push("close")}>
        <input aria-label="field" onBlur={() => steps.push("save")} />
      </Modal>,
    );
    screen.getByLabelText("field").focus();
    fireEvent.keyDown(screen.getByLabelText("field"), { key: "Escape" });
    expect(steps).toEqual(["save", "close"]);
  });

  it("gives focus back when it is unmounted while open", () => {
    const opener = document.createElement("button");
    document.body.append(opener);
    opener.focus();
    const { unmount } = render(
      <Modal open title="Hello" onClose={() => {}}>
        body
      </Modal>,
    );
    expect(screen.getByRole("dialog")).toHaveFocus();
    unmount();
    expect(opener).toHaveFocus();
  });

  it("leaves focus with what the close focused", () => {
    const { other, close } = opened();
    screen.getByLabelText("field").focus();
    other.focus();
    close();
    expect(other).toHaveFocus();
  });

  it("blurs a field on a backdrop press and keeps the press from moving focus", () => {
    const onClose = vi.fn();
    opened(onClose);
    const field = screen.getByLabelText("field");
    field.focus();
    const blur = vi.fn();
    field.addEventListener("blur", blur);
    expect(fireEvent.mouseDown(screen.getByRole("presentation"))).toBe(false);
    expect(blur).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("focuses its card when it opens, and leaves a field alone after that", () => {
    const view = (open: boolean, onClose = () => {}) => (
      <Modal open={open} title="Hello" onClose={onClose}>
        <input aria-label="field" />
      </Modal>
    );
    const { rerender } = render(view(false));
    rerender(view(true));
    expect(screen.getByRole("dialog")).toHaveFocus();
    screen.getByLabelText("field").focus();
    rerender(view(true, () => {}));
    expect(screen.getByLabelText("field")).toHaveFocus();
  });

  it("leaves an autoFocus child focused and still remembers the opener", () => {
    const opener = document.createElement("button");
    document.body.append(opener);
    opener.focus();
    const { unmount } = render(
      <Modal open title="Hello" onClose={() => {}}>
        <input aria-label="field" autoFocus />
      </Modal>,
    );
    expect(screen.getByLabelText("field")).toHaveFocus();
    unmount();
    expect(opener).toHaveFocus();
  });
});
