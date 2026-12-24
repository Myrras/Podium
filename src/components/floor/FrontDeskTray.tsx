/** The front desk's tray: its button with the number of finished jobs, and the list in its popover. */

import { useState, type CSSProperties } from "react";

import type { JobSummary } from "../../ipc/jobs";
import { formatRelativeTime } from "../../lib/dateFormat";
import { groupJobs } from "../../lib/jobs";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import styles from "./FrontDeskTray.module.css";

/** More finished jobs than this get a search field. */
const SEARCH_FROM = 10;

const asker = (job: JobSummary) =>
  job.origin.type === "colleague" ? job.origin.name : "You";

export function TrayButton() {
  const count = useJobStore((s) => groupJobs(s.jobs, s.order).done.length);
  const open = useFloorStore((s) => s.deskPopover === "tray");
  return (
    <button
      type="button"
      className={styles.tray}
      aria-label={count ? `Finished jobs: ${count}` : "Finished jobs"}
      title="Finished jobs"
      data-desk="tray"
      aria-expanded={open}
      onClick={() => useFloorStore.getState().toggleDesk("tray")}
    >
      {/* The pile grows with the count, up to the height of the box. */}
      <i
        aria-hidden="true"
        style={{ "--pile": `${Math.min(16, count * 4)}px` } as CSSProperties}
      />
      {count > 0 && <span>{count}</span>}
    </button>
  );
}

export function TrayList() {
  const jobs = useJobStore((s) => s.jobs);
  const order = useJobStore((s) => s.order);
  const reopen = useJobStore((s) => s.reopen);
  const openJob = useFloorStore((s) => s.openJob);
  const [query, setQuery] = useState("");
  const done = groupJobs(jobs, order).done.sort(
    (a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt),
  );
  const searchable = done.length > SEARCH_FROM;
  const needle = searchable ? query.trim().toLowerCase() : "";
  const shown = done.filter((j) =>
    `${j.title}\n${asker(j)}`.toLowerCase().includes(needle),
  );
  if (done.length === 0)
    return <p className={styles.empty}>Nothing finished yet.</p>;
  return (
    <>
      {searchable && (
        <div className={styles.search}>
          <input
            type="search"
            aria-label="Search finished jobs"
            placeholder="Search"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key !== "Escape" || !query) return;
              e.preventDefault(); // clears the search, keeps the popover
              setQuery("");
            }}
          />
        </div>
      )}
      {shown.length === 0 && <p className={styles.empty}>No match.</p>}
      <ul className={styles.list} role="list">
        {shown.map((job) => (
          <li key={job.id} className={styles.row}>
            <button
              type="button"
              className={styles.open}
              onClick={() => openJob(job.id)}
            >
              <span className={styles.title}>{job.title}</span>
              <span className={styles.meta}>
                {asker(job)} · {formatRelativeTime(job.updatedAt)}
              </span>
            </button>
            <button
              type="button"
              aria-label={`Reopen ${job.title}`}
              onClick={() => void reopen(job.id)}
            >
              Reopen
            </button>
          </li>
        ))}
      </ul>
    </>
  );
}
