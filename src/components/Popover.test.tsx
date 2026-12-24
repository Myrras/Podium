import { fireEvent, render, screen } from "@testing-library/react";
import { createPortal } from "react-dom";
import { act, useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { followCamera } from "../lib/floor/follow";
import { useFloorStore } from "../state/floorStore";
import { Modal } from "./Modal";
import { Popover, PopoverSlot, placePopover } from "./Popover";

const vp = { w: 1000, h: 800 };
const size = { w: 200, h: 100 };

describe("placePopover", () => {
  it("centres 8px under the anchor", () => {
    expect(placePopover({ x: 400, y: 100, w: 100, h: 20 }, size, vp)).toEqual({
      left: 350,
      top: 128,
      above: false,
    });
  });
  it("goes above when below does not fit", () => {
    expect(placePopover({ x: 400, y: 700, w: 100, h: 20 }, size, vp)).toEqual({
      left: 350,
      top: 592,
      above: true,
    });
  });
  it("stays 6px inside the window", () => {
    expect(placePopover({ x: 0, y: 100, w: 10, h: 20 }, size, vp).left).toBe(6);
    expect(placePopover({ x: 990, y: 100, w: 10, h: 20 }, size, vp).left).toBe(
      794,
    );
  });
});

function setup() {
  const anchor = document.createElement("button");
  document.body.append(anchor);
  const onClose = vi.fn();
  render(
    <Popover anchor={anchor} title="Items" onClose={onClose}>
      <button>inside</button>
    </Popover>,
  );
  return { anchor, onClose };
}

describe("Popover", () => {
  it("renders nothing without an anchor", () => {
    render(
      <Popover anchor={null} title="x" onClose={() => {}}>
        body
      </Popover>,
    );
    expect(screen.queryByText("body")).toBeNull();
  });

  it("closes on ×", () => {
    const { onClose } = setup();
    fireEvent.click(screen.getByLabelText("Close"));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("closes on Esc inside, without bubbling", () => {
    const { onClose } = setup();
    const outer = vi.fn();
    document.addEventListener("keydown", outer);
    fireEvent.keyDown(screen.getByText("inside"), { key: "Escape" });
    document.removeEventListener("keydown", outer);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(outer).not.toHaveBeenCalled();
  });

  it("ignores Esc an inline editor already handled", () => {
    const anchor = document.createElement("button");
    document.body.append(anchor);
    const onClose = vi.fn();
    render(
      <Popover anchor={anchor} title="t" onClose={onClose}>
        <input
          aria-label="edit"
          onKeyDown={(e) => {
            if (e.key === "Escape") e.preventDefault();
          }}
        />
      </Popover>,
    );
    fireEvent.keyDown(screen.getByLabelText("edit"), { key: "Escape" });
    expect(onClose).not.toHaveBeenCalled();
  });

  it("ignores Esc from a portalled child and lets it reach document", () => {
    const anchor = document.createElement("button");
    document.body.append(anchor);
    const onClose = vi.fn();
    render(
      <Popover anchor={anchor} title="t" onClose={onClose}>
        {createPortal(<button>in modal</button>, document.body)}
      </Popover>,
    );
    const outer = vi.fn();
    document.addEventListener("keydown", outer);
    fireEvent.keyDown(screen.getByText("in modal"), { key: "Escape" });
    document.removeEventListener("keydown", outer);
    expect(onClose).not.toHaveBeenCalled();
    expect(outer).toHaveBeenCalledTimes(1);
  });

  it("closes when the anchor is no longer in the document", () => {
    const anchor = document.createElement("button");
    const onClose = vi.fn();
    render(
      <Popover anchor={anchor} title="t" onClose={onClose}>
        x
      </Popover>,
    );
    expect(onClose).toHaveBeenCalled();
  });

  it("keeps open on mousedown inside [data-popover-keep]", () => {
    const { onClose } = setup();
    const map = document.createElement("div");
    map.setAttribute("data-popover-keep", "");
    const inner = document.createElement("span");
    map.append(inner);
    document.body.append(map);
    fireEvent.mouseDown(inner);
    expect(onClose).not.toHaveBeenCalled();
    map.remove();
  });

  it("closes on outside mousedown only", () => {
    const { anchor, onClose } = setup();
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.append(dialog);
    fireEvent.mouseDown(screen.getByText("inside"));
    fireEvent.mouseDown(anchor);
    fireEvent.mouseDown(dialog);
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.mouseDown(document.body);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("takes focus back when its focused child is removed, so Esc still works", async () => {
    const anchor = document.createElement("button");
    document.body.append(anchor);
    const view = (row: boolean, sizeKey?: string) => (
      <Popover anchor={anchor} title="t" onClose={() => {}} sizeKey={sizeKey}>
        {row ? <button>row</button> : "detail"}
      </Popover>
    );
    const { rerender } = render(view(true));
    screen.getByText("row").focus();
    // Opening an item removes the row and changes the sizeKey in one commit.
    await act(async () => rerender(view(false, "sample")));
    expect(screen.getByRole("group")).toHaveFocus();
  });

  it("does not take focus back after a close blurred a field", async () => {
    const anchor = document.createElement("button");
    document.body.append(anchor);
    function Field() {
      const [saved, setSaved] = useState(false);
      return saved ? (
        <span>saved</span>
      ) : (
        <input aria-label="field" onBlur={() => setSaved(true)} />
      );
    }
    // onClose keeps it mounted: the commit's DOM change is seen before the unmount.
    render(
      <Popover anchor={anchor} title="t" onClose={() => {}}>
        <Field />
      </Popover>,
    );
    screen.getByLabelText("field").focus();
    await act(async () => void fireEvent.mouseDown(document.body));
    expect(screen.getByText("saved")).toBeInTheDocument();
    expect(document.body).toHaveFocus();
  });

  it("stays open on a press on a Modal's backdrop", () => {
    const anchor = document.createElement("button");
    document.body.append(anchor);
    const onClose = vi.fn();
    render(
      <>
        <Popover anchor={anchor} title="t" onClose={onClose}>
          x
        </Popover>
        <Modal open title="Over it" onClose={() => {}}>
          body
        </Modal>
      </>,
    );
    fireEvent.mouseDown(screen.getByRole("presentation"));
    expect(onClose).not.toHaveBeenCalled();
  });

  it("shows a back button when onBack is given", () => {
    const anchor = document.createElement("button");
    document.body.append(anchor);
    const onBack = vi.fn();
    render(
      <Popover
        anchor={anchor}
        title="t"
        onClose={() => {}}
        onBack={onBack}
        backLabel="Back to To-dos"
      >
        x
      </Popover>,
    );
    fireEvent.click(screen.getByText("Back to To-dos"));
    expect(onBack).toHaveBeenCalled();
  });

  it("focuses itself on open, so Esc works at once", () => {
    const { onClose } = setup();
    const root = screen.getByRole("group");
    expect(document.activeElement).toBe(root);
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("returns focus to the anchor on close", () => {
    const anchor = document.createElement("button");
    document.body.append(anchor);
    const { unmount } = render(
      <Popover anchor={anchor} title="t" onClose={() => {}}>
        x
      </Popover>,
    );
    expect(document.activeElement).not.toBe(anchor);
    unmount();
    expect(document.activeElement).toBe(anchor);
  });

  function Closable({
    anchor,
    then,
  }: {
    anchor: HTMLElement;
    then?: () => void;
  }) {
    const [open, setOpen] = useState(true);
    return open ? (
      <Popover
        anchor={anchor}
        title="t"
        onClose={() => {
          setOpen(false);
          then?.();
        }}
      >
        <input aria-label="field" />
      </Popover>
    ) : null;
  }

  function closable(then?: () => void) {
    const anchor = document.createElement("button");
    const other = document.createElement("button");
    document.body.append(anchor, other);
    render(<Closable anchor={anchor} then={then && (() => then())} />);
    screen.getByLabelText("field").focus();
    return { anchor, other };
  }

  it.each([
    [
      "Esc",
      () =>
        fireEvent.keyDown(screen.getByLabelText("field"), { key: "Escape" }),
    ],
    ["×", () => fireEvent.click(screen.getByLabelText("Close"))],
  ])("gives focus back to the anchor on %s", (_, close) => {
    const { anchor } = closable();
    close();
    expect(screen.queryByRole("group")).toBeNull();
    expect(document.activeElement).toBe(anchor);
  });

  it("leaves the anchor alone on an outside mousedown", () => {
    const { anchor, other } = closable();
    fireEvent.mouseDown(other);
    expect(screen.queryByRole("group")).toBeNull();
    expect(document.activeElement).not.toBe(anchor);
  });

  it("leaves focus with what onClose focused", () => {
    const next = document.createElement("input");
    document.body.append(next);
    closable(() => next.focus());
    fireEvent.click(screen.getByLabelText("Close"));
    expect(document.activeElement).toBe(next);
  });

  it("shows the count after the title", () => {
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(
      <Popover anchor={anchor} title="To-dos" count={5} onClose={() => {}}>
        x
      </Popover>,
    );
    expect(screen.getByRole("heading")).toHaveTextContent("To-dos5");
  });

  it("PopoverSlot renders into the header and footer", () => {
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(
      <Popover anchor={anchor} title="t" onClose={() => {}}>
        <PopoverSlot name="header">
          <button>New</button>
        </PopoverSlot>
        <PopoverSlot name="footer">
          <button>Archive</button>
        </PopoverSlot>
      </Popover>,
    );
    expect(document.querySelector("header")).toContainElement(
      screen.getByText("New"),
    );
    expect(document.querySelector("footer")).toContainElement(
      screen.getByText("Archive"),
    );
  });

  it("PopoverSlot renders in place outside a Popover", () => {
    render(
      <div data-testid="host">
        <PopoverSlot name="header">
          <button>New</button>
        </PopoverSlot>
      </div>,
    );
    expect(screen.getByTestId("host")).toContainElement(
      screen.getByText("New"),
    );
  });
});

describe("Popover placement", () => {
  afterEach(() => {
    vi.useRealTimers();
    useFloorStore.getState().reset();
  });

  /** An anchor whose box the test moves; jsdom has no layout. */
  function anchored(follow: typeof followCamera | null = followCamera) {
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "performance"] });
    const raf = vi.spyOn(window, "requestAnimationFrame");
    const anchor = document.createElement("button");
    document.body.append(anchor);
    let x = 100;
    anchor.getBoundingClientRect = () =>
      ({ x, y: 50, width: 40, height: 20 }) as DOMRect;
    render(
      <Popover
        anchor={anchor}
        title="t"
        onClose={() => {}}
        follow={follow ?? undefined}
      >
        x
      </Popover>,
    );
    const left = () => screen.getByRole("group").style.left;
    return { raf, left, moveTo: (to: number) => (x = to) };
  }

  it("places once and runs no frame loop while idle", () => {
    const { raf, left } = anchored();
    expect(left()).toBe("120px");
    vi.advanceTimersByTime(1000);
    expect(raf).not.toHaveBeenCalled();
  });

  it("follows an animated camera jump for its transition, then stops", () => {
    const { raf, left, moveTo } = anchored();
    moveTo(300);
    act(() =>
      useFloorStore
        .getState()
        .setCamera({ x: 1, y: 0, z: 1 }, { animate: true }),
    );
    vi.advanceTimersByTime(20);
    expect(left()).toBe("320px");
    moveTo(400);
    vi.advanceTimersByTime(100);
    expect(left()).toBe("420px");
    vi.advanceTimersByTime(400);
    const calls = raf.mock.calls.length;
    moveTo(500);
    vi.advanceTimersByTime(500);
    expect(raf.mock.calls.length).toBe(calls);
    expect(left()).toBe("420px");
  });

  it("re-places one frame after a pan, and on window resize", () => {
    const { raf, left, moveTo } = anchored();
    moveTo(200);
    act(() => useFloorStore.getState().setCamera({ x: 5, y: 0, z: 1 }));
    act(() => useFloorStore.getState().setCamera({ x: 6, y: 0, z: 1 }));
    // Several pan moves in one frame share one frame.
    expect(raf).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(20);
    expect(left()).toBe("220px");
    moveTo(250);
    fireEvent(window, new Event("resize"));
    expect(left()).toBe("270px");
    expect(raf).toHaveBeenCalledTimes(1);
  });

  it("closes when its anchor gets hidden (a nameplate button, zoomed far out)", () => {
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "performance"] });
    const anchor = document.createElement("button");
    document.body.append(anchor);
    let visible = true;
    anchor.checkVisibility = () => visible;
    const onClose = vi.fn();
    render(
      <Popover
        anchor={anchor}
        title="t"
        onClose={onClose}
        follow={followCamera}
      >
        x
      </Popover>,
    );
    expect(onClose).not.toHaveBeenCalled();
    visible = false;
    act(() => useFloorStore.getState().setCamera({ x: 0, y: 0, z: 0.3 }));
    vi.advanceTimersByTime(20);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("ignores the camera without a follow", () => {
    const { raf, left, moveTo } = anchored(null);
    moveTo(300);
    act(() => useFloorStore.getState().setCamera({ x: 5, y: 0, z: 1 }));
    vi.advanceTimersByTime(20);
    expect(raf).not.toHaveBeenCalled();
    expect(left()).toBe("120px");
  });
});

describe("Popover sizeKey", () => {
  afterEach(() => {
    localStorage.removeItem("podium.size.sample");
    vi.unstubAllGlobals();
  });

  function sized(sizeKey?: string) {
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(
      <Popover anchor={anchor} title="t" onClose={() => {}} sizeKey={sizeKey}>
        body
      </Popover>,
    );
    return screen.getByRole("group");
  }

  it("without it: not resizable, the width prop only", () => {
    const el = sized();
    expect(el).not.toHaveAttribute("data-resizable");
    expect(el.style.getPropertyValue("--popover-w")).toBe("360px");
    expect(el.style.height).toBe("");
  });

  it("restores the saved size", () => {
    localStorage.setItem("podium.size.sample", '{"w":500,"h":400}');
    const el = sized("sample");
    expect(el).toHaveAttribute("data-resizable");
    expect(el.style.width).toBe("500px");
    expect(el.style.height).toBe("400px");
  });

  it("a saved size bigger than the window falls back to the default", () => {
    localStorage.setItem(
      "podium.size.sample",
      JSON.stringify({ w: window.innerWidth, h: 400 }),
    );
    const el = sized("sample");
    expect(el.style.width).toBe("");
    expect(el.style.height).toBe("");
    expect(el).not.toHaveAttribute("data-sized");
  });

  it("saves a dragged size, not a content-driven one", () => {
    const callbacks: ((entries: unknown[]) => void)[] = [];
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(cb: (entries: unknown[]) => void) {
          callbacks.push(cb);
        }
        observe() {}
        disconnect() {}
      },
    );
    const el = sized("sample");
    const fire = () => act(() => callbacks.forEach((cb) => cb([])));
    fire();
    expect(localStorage.getItem("podium.size.sample")).toBeNull();

    // The native corner handle writes an inline size.
    el.style.width = "450px";
    el.style.height = "300px";
    Object.defineProperty(el, "offsetWidth", { value: 450 });
    Object.defineProperty(el, "offsetHeight", { value: 300 });
    fire();
    expect(JSON.parse(localStorage.getItem("podium.size.sample")!)).toEqual({
      w: 450,
      h: 300,
    });
    expect(el).toHaveAttribute("data-sized");
  });
});

describe("Popover corner drag", () => {
  afterEach(() => vi.unstubAllGlobals());

  /** An anchor and popover width the test moves, with a ResizeObserver it fires. */
  function dragged() {
    const observers = new Set<{
      targets: Element[];
      cb: (entries: { target: Element }[]) => void;
    }>();
    vi.stubGlobal(
      "ResizeObserver",
      class {
        targets: Element[] = [];
        cb: (entries: { target: Element }[]) => void;
        constructor(cb: (entries: { target: Element }[]) => void) {
          this.cb = cb;
          observers.add(this);
        }
        observe(el: Element) {
          this.targets.push(el);
        }
        disconnect() {
          observers.delete(this);
        }
      },
    );
    const anchor = document.createElement("button");
    document.body.append(anchor);
    let x = 400;
    anchor.getBoundingClientRect = () =>
      ({ x, y: 50, width: 40, height: 20 }) as DOMRect;
    const popover = (sizeKey?: string) => (
      <Popover anchor={anchor} title="t" onClose={() => {}} sizeKey={sizeKey}>
        x
      </Popover>
    );
    const { rerender } = render(popover("sample"));
    const el = screen.getByRole("group");
    let width = 200;
    Object.defineProperty(el, "offsetWidth", { get: () => width });
    const fire = (target: Element) =>
      act(() =>
        observers.forEach((o) => {
          if (o.targets.includes(target)) o.cb([{ target }]);
        }),
      );
    fire(el);
    expect(el.style.left).toBe("320px");
    const drag = () => {
      el.style.width = "300px";
      width = 300;
      fire(el);
    };
    return {
      el,
      anchor,
      fire,
      drag,
      moveTo: (to: number) => (x = to),
      resizeTo: (w: number) => (width = w),
      setSizeKey: (k?: string) => rerender(popover(k)),
    };
  }

  afterEach(() => localStorage.removeItem("podium.size.sample"));

  it("stays put while its corner is dragged", () => {
    const { el, fire, drag } = dragged();
    drag();
    expect(el.style.left).toBe("320px");
    fire(el);
    expect(el.style.left).toBe("320px");
  });

  it("places again for a window resize, its anchor and its content", () => {
    const { el, anchor, fire, drag, moveTo, resizeTo } = dragged();
    drag();
    fireEvent(window, new Event("resize"));
    expect(el.style.left).toBe("320px");
    resizeTo(320);
    fire(el);
    expect(el.style.left).toBe("260px");
    moveTo(500);
    fire(anchor);
    expect(el.style.left).toBe("360px");
  });

  it("places again when sizeKey changes the size", () => {
    const { el, drag, setSizeKey } = dragged();
    drag();
    setSizeKey(undefined);
    expect(el.style.width).toBe("");
    expect(el.style.left).toBe("270px");
  });
});

describe("Popover open={false}", () => {
  function Hideable({
    anchor,
    open,
    onClose,
    note = "",
  }: {
    anchor: HTMLElement | null;
    open: boolean;
    onClose: () => void;
    note?: string;
  }) {
    return (
      <Popover
        anchor={anchor}
        open={open}
        title="t"
        onClose={onClose}
        follow={followCamera}
      >
        <input aria-label="field" />
        {note && <p>{note}</p>}
      </Popover>
    );
  }

  function Toggled({ anchor }: { anchor: HTMLElement }) {
    const [open, setOpen] = useState(true);
    return (
      <>
        <button onClick={() => setOpen(true)}>reopen</button>
        <Hideable
          anchor={open ? anchor : null}
          open={open}
          onClose={() => setOpen(false)}
        />
      </>
    );
  }

  it.each([
    [
      "Esc",
      () =>
        fireEvent.keyDown(screen.getByLabelText("field"), { key: "Escape" }),
    ],
    ["×", () => fireEvent.click(screen.getByLabelText("Close"))],
  ])("hides on %s, hands focus to the anchor and reopens", async (_, close) => {
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(<Toggled anchor={anchor} />);
    const popover = screen.getByRole("group");
    screen.getByLabelText("field").focus();
    await act(async () => void close());
    expect(popover).not.toBeVisible();
    expect(popover).toHaveAttribute("inert");
    expect(anchor).toHaveFocus();

    fireEvent.click(screen.getByText("reopen"));
    expect(screen.getByRole("group")).toBe(popover);
    expect(popover).toBeVisible();
    expect(popover).toHaveFocus();
  });

  it("lets go of the keyboard when hidden from outside, and stays off it", async () => {
    const anchor = document.createElement("button");
    document.body.append(anchor);
    const view = (open: boolean, note?: string) => (
      <Hideable
        anchor={open ? anchor : null}
        open={open}
        onClose={() => {}}
        note={note}
      />
    );
    const { rerender } = render(view(true));
    screen.getByLabelText("field").focus();
    anchor.remove();
    rerender(view(false));
    expect(document.body).toHaveFocus();
    // Its content keeps changing while hidden (a streaming chat).
    await act(async () => rerender(view(false, "sample")));
    expect(document.body).toHaveFocus();
  });

  it("does not call onClose while hidden, with its anchor hidden or gone", () => {
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "performance"] });
    const anchor = document.createElement("button");
    document.body.append(anchor);
    anchor.checkVisibility = () => false;
    const onClose = vi.fn();
    const { rerender } = render(
      <Hideable anchor={anchor} open={false} onClose={onClose} />,
    );
    const nudge = () => {
      fireEvent(window, new Event("resize"));
      act(() => useFloorStore.getState().setCamera({ x: 2, y: 0, z: 0.3 }));
      vi.advanceTimersByTime(20);
    };
    nudge();
    anchor.remove();
    rerender(<Hideable anchor={null} open={false} onClose={onClose} />);
    nudge();
    fireEvent.mouseDown(document.body);
    expect(onClose).not.toHaveBeenCalled();
    vi.useRealTimers();
  });
});
