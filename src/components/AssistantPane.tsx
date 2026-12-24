/**
 * The personal assistant panel (Project mode) — a collapsible island on the
 * right of the app, workspace-wide (it is not tied to the selected project).
 *
 * A strip with the house bot, then the job composer on top of the job list;
 * opening a job replaces the list by its thread. The header's Chat switch
 * shows the conversation (`AssistantChat`) with the Responses list and the
 * sub-agents instead. In Floor mode the assistant is the front desk.
 */

import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { create } from "zustand";

import { useJobStore } from "../state/jobStore";
import { useLayoutStore } from "../state/layoutStore";
import { useProcessStore } from "../state/processStore";
import { AssistantChat } from "./AssistantChat";
import { AssistantDesk, useAssistantDesk } from "./AssistantDesk";
import { ResponsesSection } from "./ResponsesSection";
import { SubagentsSection } from "./SubagentsSection";
import { CloseIcon } from "./icons";
import { JobComposer } from "./jobs/JobComposer";
import { JobList } from "./jobs/JobList";
import { JobThread, type JobTab } from "./jobs/JobThread";
import styles from "./AssistantPane.module.css";

/** Shared with the Settings → Assistant tab, which mirrors this same picker. */
export { AUTONOMY_LABELS } from "./AssistantChat";

/** Which view the panel shows, for as long as the app runs. */
export const usePaneView = create(() => ({ chat: false }));

export function AssistantPane() {
  const desk = useAssistantDesk();
  const setAssistantOpen = useLayoutStore((s) => s.setAssistantOpen);
  const width = useLayoutStore((s) => s.assistantWidth);
  const chat = usePaneView((s) => s.chat);

  const [openId, setOpenId] = useState<string | null>(null);
  const [openTab, setOpenTab] = useState<JobTab>();
  const paneRef = useRef<HTMLElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  /** Where the open thread was opened from, to return there. */
  const from = useRef<{ id: string; top: number } | null>(null);

  function open(id: string, tab?: JobTab) {
    from.current = { id, top: listRef.current?.scrollTop ?? 0 };
    setOpenId(id);
    setOpenTab(tab);
  }

  useLayoutEffect(() => {
    const list = listRef.current;
    if (openId !== null || !list || !from.current) return;
    const { id, top } = from.current;
    from.current = null;
    list.scrollTop = top;
    [...list.querySelectorAll<HTMLElement>("[data-job]")]
      .find((el) => el.dataset.job === id)
      ?.querySelector<HTMLButtonElement>("h3 button")
      ?.focus();
  }, [openId]);

  useEffect(() => {
    if (openId === null || chat) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      const target = e.target as Element;
      // The terminal keeps its Esc; so does anything outside the panel.
      if (target !== document.body && !paneRef.current?.contains(target))
        return;
      if (target.closest(".xterm")) return;
      setOpenId(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [openId, chat]);

  // Switching views remounts the header, which would drop the focus.
  const switchRef = useRef<HTMLButtonElement>(null);
  const switched = useRef(false);
  useEffect(() => {
    if (switched.current) switchRef.current?.focus();
    switched.current = false;
  }, [chat]);

  const header = (controls?: ReactNode) => (
    <header className={styles.header}>
      <div className={styles.stage}>
        <AssistantDesk state={desk.state} helpers={desk.helpers}>
          <span className={styles.title}>Assistant</span>
        </AssistantDesk>
      </div>
      {controls}
      <button
        ref={switchRef}
        type="button"
        className={styles.switch}
        aria-pressed={chat}
        title={chat ? "Back to the jobs" : "Show the chat"}
        onClick={() => {
          switched.current = true;
          usePaneView.setState({ chat: !chat });
        }}
      >
        Chat
      </button>
      <button
        type="button"
        className={styles.iconBtn}
        aria-label="Hide assistant"
        title="Hide assistant"
        onClick={() => setAssistantOpen(false)}
      >
        <CloseIcon />
      </button>
    </header>
  );

  return (
    <aside
      ref={paneRef}
      className={styles.pane}
      style={{ width, minWidth: width }}
      aria-label="Personal assistant"
      data-assistant-pane="true"
    >
      {chat ? (
        <AssistantChat header={header}>
          <ResponsesSection />
          <SubagentsSection />
        </AssistantChat>
      ) : (
        <>
          {header()}
          <div className={styles.composer}>
            <JobComposer
              takesRequests
              onCreated={() => {
                // Show the new card; the focus stays in the composer.
                from.current = null;
                setOpenId(null);
              }}
            />
          </div>
          <div ref={listRef} className={styles.list} hidden={openId !== null}>
            <JobList onOpen={open} />
          </div>
          {openId !== null && (
            <OpenJob
              // Another job starts over, with the focus on Back.
              key={openId}
              id={openId}
              tab={openTab}
              onBack={() => setOpenId(null)}
              onOpenJob={(id) => {
                setOpenTab(undefined);
                setOpenId(id);
              }}
            />
          )}
        </>
      )}
    </aside>
  );
}

function OpenJob({
  id,
  tab,
  onBack,
  onOpenJob,
}: {
  id: string;
  tab?: JobTab;
  onBack: () => void;
  onOpenJob: (id: string) => void;
}) {
  const processId = useJobStore((s) => s.jobs[id]?.agent?.processId);
  const active = useProcessStore((s) => s.activeProcessId);
  // A sub-agent's terminal is in the work area by its own route.
  const openSubagent = useLayoutStore((s) => s.openSubagent);
  const asSubagent = !!processId && processId === openSubagent;
  // Anything else in the work area takes the terminal's place there.
  const covered = useLayoutStore(
    (s) => !!(s.openBoard || s.openScratchpad || s.openTodo || s.openSubagent),
  );
  const inWorkArea =
    asSubagent || (!!processId && processId === active && !covered);
  return (
    <div className={styles.thread}>
      <button
        type="button"
        className={`${styles.back} ghost`}
        autoFocus
        onClick={onBack}
      >
        ← Back
      </button>
      <JobThread
        id={id}
        defaultTab={tab}
        onOpenJob={onOpenJob}
        onShowHere={
          inWorkArea
            ? () => {
                if (asSubagent) useLayoutStore.getState().clearOpenSubagent();
                else useProcessStore.getState().setActiveProcess(null);
              }
            : undefined
        }
      />
    </div>
  );
}
