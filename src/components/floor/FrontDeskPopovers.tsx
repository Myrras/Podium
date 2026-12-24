/**
 * The front desk's popovers, above the desk: what needs the user (+N), the
 * finished jobs (tray) and the assistant chat (house bot). Anchored on
 * `data-desk="<chat|list|tray>"`;
 * closes when the anchor is gone (the Git board replaced the map). The chat
 * stays mounted (hidden) after its first open, so reopening shows the log as
 * it was, without re-rendering or refetching it.
 */

import { useEffect, useState } from "react";

import { groupJobs, jobAgentKeys } from "../../lib/jobs";
import { useAssistantStore } from "../../state/assistantStore";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { AssistantChat } from "../AssistantChat";
import { deskLine, useAssistantDesk } from "../AssistantDesk";
import { Popover, PopoverSlot } from "../Popover";
import { ResponsesSection } from "../ResponsesSection";
import { JobBrief } from "./FrontDesk";
import { TrayList } from "./FrontDeskTray";
import styles from "./FrontDeskPopovers.module.css";

export function FrontDeskPopovers() {
  const desk = useFloorStore((s) => s.deskPopover);
  const closeDesk = useFloorStore((s) => s.closeDesk);
  const anchor = desk
    ? document.querySelector<HTMLElement>(`[data-desk="${desk}"]`)
    : null;

  const chatOpen = desk === "chat" && anchor !== null;
  const [chatMounted, setChatMounted] = useState(false);
  if (chatOpen && !chatMounted) setChatMounted(true);

  useEffect(() => {
    if (desk && !anchor) closeDesk();
  }, [desk, anchor, closeDesk]);

  return (
    <>
      {desk === "list" && anchor && (
        <Popover
          key="list"
          anchor={anchor}
          title="What needs you"
          width={380}
          flush
          onClose={closeDesk}
        >
          {/* As in the pane: selecting text here is reading, not picking context. */}
          <div className={styles.list} data-assistant-pane="true">
            <NeedsList />
          </div>
        </Popover>
      )}
      {desk === "tray" && anchor && (
        <Popover
          key="tray"
          anchor={anchor}
          title="Finished jobs"
          width={360}
          flush
          onClose={closeDesk}
        >
          <div className={styles.list}>
            <TrayList />
          </div>
        </Popover>
      )}
      {(chatOpen || chatMounted) && (
        <ChatPopover
          anchor={chatOpen ? anchor : null}
          open={chatOpen}
          onClose={closeDesk}
        />
      )}
    </>
  );
}

/** Every job that needs the user, then the Responses list. */
function NeedsList() {
  const jobs = useJobStore((s) => s.jobs);
  const order = useJobStore((s) => s.order);
  const responses = useAssistantStore((s) => s.responses);
  const { forYou } = groupJobs(jobs, order);
  // As on the desk: an agent with a job is listed as that job, not twice.
  const withJob = jobAgentKeys(jobs);
  return (
    <>
      {forYou.length > 0 && (
        <ul className={styles.jobs} role="list" aria-label="Jobs that need you">
          {forYou.map((job) => (
            <li key={job.id}>
              <JobBrief job={job} inList />
            </li>
          ))}
        </ul>
      )}
      {/* Its "Nothing needs you" would contradict the jobs above. */}
      {(forYou.length === 0 || responses.some((r) => !withJob.has(r.key))) && (
        <ResponsesSection hideKeys={withJob} />
      )}
    </>
  );
}

function ChatPopover({
  anchor,
  open,
  onClose,
}: {
  anchor: HTMLElement | null;
  open: boolean;
  onClose: () => void;
}) {
  const { state, helpers } = useAssistantDesk();
  return (
    <Popover
      key="chat"
      anchor={anchor}
      title={
        <>
          Assistant
          <span className={styles.line} data-state={state}>
            {deskLine(state, helpers)}
          </span>
        </>
      }
      width={420}
      flush
      open={open}
      onClose={onClose}
    >
      <AssistantChat
        className={styles.chat}
        header={(controls) => (
          <PopoverSlot name="header">{controls}</PopoverSlot>
        )}
      />
    </Popover>
  );
}
