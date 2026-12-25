/**
 * What a routine is and may do, to read before saying yes to it: every tool by
 * name, those that only read apart from the rest. Plain text only.
 */

import type { InventoryTool, RoutineFields } from "../../ipc/routines";
import {
  FILES,
  modelName,
  type NamedFolder,
  NO_ASKING,
  placeName,
  runsQuery,
  scheduleLine,
  sends,
  SHELL_WARNING,
  splitTools,
  toolParts,
} from "../../lib/routines";
import styles from "./Routines.module.css";

interface Props {
  fields: RoutineFields;
  /**
   * The tools of its place with their marks (`toolsOf` an inventory). One that
   * is not among them is shown as not known to only read.
   */
  tools?: InventoryTool[];
  /** What its place could be taken for, as for `placeName`. */
  others: NamedFolder[];
}

export function RoutineSummary({ fields, tools, others }: Props) {
  const { reads, changes, unknown } = splitTools(fields.tools, tools);
  const { files, shell, subagents } = fields.tools;
  const uses = fields.tools.mcp.length > 0;
  return (
    <dl className={styles.summary}>
      <dt>Does</dt>
      <dd className={styles.plain}>{fields.prompt}</dd>
      <dt>When</dt>
      <dd>{scheduleLine(fields.schedule)}</dd>
      <dt>Where</dt>
      <dd>{placeName(fields.place, others)}</dd>
      <dt>Model</dt>
      <dd>{modelName(fields.model)}</dd>
      {reads.length > 0 && (
        <>
          <dt>Only reads</dt>
          <dd>
            <Names names={reads.map((t) => t.name)} />
          </dd>
        </>
      )}
      {changes.length > 0 && (
        <>
          <dt>Can change or send</dt>
          <dd>
            <Names
              names={changes.map((t) => t.name)}
              data={changes.filter(runsQuery).map((t) => t.name)}
            />
          </dd>
        </>
      )}
      {unknown.length > 0 && (
        <>
          <dt>May change or send, not known</dt>
          <dd>
            <Names names={unknown} />
          </dd>
        </>
      )}
      {!uses && (
        <>
          <dt>Tools</dt>
          <dd>None</dd>
        </>
      )}
      <dt>Files</dt>
      <dd>{FILES[files]}</dd>
      {subagents && (
        <>
          <dt>Sub-agents</dt>
          <dd>May start them, with the same tools</dd>
        </>
      )}
      {shell && (
        <>
          <dt>Shell</dt>
          <dd>{SHELL_WARNING}</dd>
        </>
      )}
      {(sends(fields.tools, tools) || unknown.length > 0) && (
        <dd className={styles.wide}>{NO_ASKING}</dd>
      )}
    </dl>
  );
}

export function Names({
  names,
  data = [],
}: {
  names: string[];
  data?: string[];
}) {
  return (
    <ul className={styles.names}>
      {names.map((name) => {
        const { server, label } = toolParts(name);
        return (
          <li key={name} title={name}>
            {label}
            {server && <small> {server}</small>}
            {data.includes(name) && <small> · can change data</small>}
          </li>
        );
      })}
    </ul>
  );
}
