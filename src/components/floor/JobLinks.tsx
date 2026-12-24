/**
 * Lines on the floor between the desks of jobs that work in the same files, in
 * the space between the desks and under them.
 */

import { DESK_H, deskSpot, linkPath } from "../../lib/floor/geometry";
import type { RoomModel } from "../../lib/floor/types";
import styles from "./JobLinks.module.css";

export function JobLinks({ room: { desks, rect } }: { room: RoomModel }) {
  const links = desks.flatMap(({ job: a }, i) =>
    desks.flatMap(({ job: b }, j) =>
      j > i && a && b && a.linked.includes(b.id) ? [{ a, b, i, j }] : [],
    ),
  );
  if (links.length === 0) return null;
  return (
    <svg
      className={styles.links}
      width={rect.w}
      height={deskSpot(rect.w, desks.length - 1).y + DESK_H}
    >
      {links.map(({ a, b, i, j }) => (
        <path
          key={`${a.id} ${b.id}`}
          className={styles.link}
          role="img"
          aria-label={`${a.title} works in the same files as ${b.title}`}
          d={linkPath(deskSpot(rect.w, i), deskSpot(rect.w, j))}
        />
      ))}
    </svg>
  );
}
