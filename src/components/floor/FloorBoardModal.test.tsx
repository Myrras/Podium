import { act, fireEvent, render, screen } from "@testing-library/react";
import { createPortal } from "react-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => undefined)),
}));
vi.mock("../GitBoard", () => ({
  GitBoard: ({ projectId }: { projectId: string }) => (
    <div>
      Board of {projectId}
      <input
        type="search"
        aria-label="Search board"
        onKeyDown={(e) => {
          if (e.key === "Escape") e.preventDefault();
        }}
      />
      {createPortal(<button>In a modal</button>, document.body)}
    </div>
  ),
}));

import { useIssueStore } from "../../state/issueStore";
import { useLayoutStore } from "../../state/layoutStore";
import { FloorBoardModal } from "./FloorBoardModal";

const open = () =>
  act(() => useLayoutStore.setState({ openBoard: { projectId: "proj-1" } }));

beforeEach(() => {
  vi.clearAllMocks();
  localStorage.removeItem("podium.size.board");
  useIssueStore.setState({
    startAutoRefresh: vi.fn(() => () => undefined),
    loadOverview: vi.fn(() => Promise.resolve()),
  });
  useLayoutStore.setState({ openBoard: null });
});

describe("FloorBoardModal", () => {
  it("renders nothing while no board is open", () => {
    render(<FloorBoardModal />);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("shows the board and closes on a click beside the card, not on it", () => {
    render(<FloorBoardModal />);
    open();
    expect(screen.getByRole("dialog", { name: "Git board" })).toHaveTextContent(
      "Board of proj-1",
    );
    fireEvent.mouseDown(screen.getByRole("dialog"));
    expect(useLayoutStore.getState().openBoard).not.toBeNull();
    fireEvent.mouseDown(screen.getByRole("presentation"));
    expect(useLayoutStore.getState().openBoard).toBeNull();
  });

  it("closes on Esc, but not on Esc in the search field", () => {
    render(<FloorBoardModal />);
    open();
    fireEvent.keyDown(screen.getByLabelText("Search board"), { key: "Escape" });
    expect(useLayoutStore.getState().openBoard).not.toBeNull();
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    expect(useLayoutStore.getState().openBoard).toBeNull();
  });

  it("takes focus when it opens, so Esc closes it", () => {
    render(<FloorBoardModal />);
    open();
    expect(document.activeElement).toBe(screen.getByRole("dialog"));
    fireEvent.keyDown(document.activeElement!, { key: "Escape" });
    expect(useLayoutStore.getState().openBoard).toBeNull();
  });

  it("takes focus back when its focused element is removed", async () => {
    render(<FloorBoardModal />);
    open();
    const card = screen.getByRole("dialog");
    const gone = document.createElement("button");
    card.append(gone);
    gone.focus();
    await act(async () => gone.remove());
    expect(card).toHaveFocus();
  });

  it("leaves the keys of a modal portalled out of the board alone", () => {
    render(<FloorBoardModal />);
    open();
    const inModal = screen.getByRole("button", { name: "In a modal" });
    inModal.focus();
    fireEvent.keyDown(inModal, { key: "Tab" });
    expect(document.activeElement).toBe(inModal);
    fireEvent.keyDown(inModal, { key: "Escape" });
    expect(useLayoutStore.getState().openBoard).not.toBeNull();
  });

  it("opens at its saved size, or the default when that no longer fits", () => {
    localStorage.setItem("podium.size.board", '{"w":700,"h":500}');
    const { unmount } = render(<FloorBoardModal />);
    open();
    expect(screen.getByRole("dialog").style.width).toBe("700px");
    expect(screen.getByRole("dialog").style.height).toBe("500px");
    unmount();

    localStorage.setItem(
      "podium.size.board",
      JSON.stringify({ w: 700, h: window.innerHeight }),
    );
    render(<FloorBoardModal />);
    expect(screen.getByRole("dialog").style.width).toBe("");
  });

  /** A focused button standing in for what opened the board, and the map. */
  function openedFrom() {
    const opener = document.createElement("button");
    const map = document.createElement("div");
    map.tabIndex = -1;
    map.dataset.floorMap = "";
    document.body.append(opener, map);
    render(<FloorBoardModal />);
    opener.focus();
    open();
    return { opener, map };
  }

  afterEach(() =>
    document.body.querySelectorAll("[data-floor-map]").forEach((el) => {
      el.remove();
    }),
  );

  it("gives focus back to the opener on Esc", () => {
    const { opener } = openedFrom();
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    expect(opener).toHaveFocus();
  });

  it("gives focus back on a backdrop press, and keeps the press from moving it", () => {
    const { opener } = openedFrom();
    expect(fireEvent.mouseDown(screen.getByRole("presentation"))).toBe(false);
    expect(opener).toHaveFocus();
  });

  it("gives focus to the map when the opener is gone", () => {
    const { opener, map } = openedFrom();
    opener.remove();
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    expect(map).toHaveFocus();
  });

  it("wraps Shift+Tab from the card to the last control", () => {
    render(<FloorBoardModal />);
    open();
    expect(screen.getByRole("dialog")).toHaveFocus();
    fireEvent.keyDown(screen.getByRole("dialog"), {
      key: "Tab",
      shiftKey: true,
    });
    expect(screen.getByLabelText("Search board")).toHaveFocus();
  });
});
