/**
 * Where a colleague writes, and who that is by id: anyone can take a name. In
 * small text, for whoever wants to check it.
 */

import type { JobSummary } from "../../ipc/jobs";
import { placeOf } from "../../lib/jobs";
import styles from "./JobThread.module.css";

const SOURCES: Record<string, string> = { slack: "Slack", teams: "Teams" };

export function Whereabouts({
  source,
  conversation,
  person,
}: {
  source: string;
  conversation: string;
  person?: string;
}) {
  const parts = [
    SOURCES[source.toLowerCase()] ?? source,
    placeOf(source, conversation),
    person && `person ${person}`,
    `conversation ${conversation}`,
  ];
  return <p className={styles.small}>{parts.filter(Boolean).join(" · ")}</p>;
}

/** The same for the colleague who asked for `job`. */
export function AskerWhereabouts({ job }: { job: JobSummary }) {
  if (job.origin.type !== "colleague") return null;
  return <Whereabouts {...job.origin} person={job.askerId} />;
}
