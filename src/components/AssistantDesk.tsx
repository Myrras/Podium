/**
 * The assistant's body: the house bot (fixed grey, headset) with a one-line
 * state. Reused on the Floor's front desk.
 */

import type { CSSProperties, ReactNode } from "react";

import { useAssistantStore } from "../state/assistantStore";
import { noteSheet } from "../lib/floor/sprites";
import { Bot } from "./floor/Bot";
import styles from "./AssistantDesk.module.css";

export type AssistantDeskState = "idle" | "reading" | "off";

/** Body colour no agent palette uses. */
export const HOUSE_COLOR = "#c9d1d9";
/** The headset design in `lib/floor/sprites.ts`. */
const HEADSET = 6;

/** Desk state, from the assistant store. */
export function useAssistantDesk(): AssistantDeskState {
  const enabled = useAssistantStore((s) => s.enabled);
  const sweeping = useAssistantStore((s) => s.sweeping);
  if (!enabled) return "off";
  return sweeping ? "reading" : "idle";
}

export function deskLine(state: AssistantDeskState): string {
  switch (state) {
    case "off":
      return "Off";
    case "reading":
      return "Checking Slack & Teams";
    default:
      return "Idle";
  }
}

export function AssistantDesk({
  state,
  size = 48,
  hideLine = false,
  children,
}: {
  state: AssistantDeskState;
  size?: number;
  /** The host shows the state line itself (the front desk, under its baseline). */
  hideLine?: boolean;
  /** Shown above the state line (the pane's title). */
  children?: ReactNode;
}) {
  return (
    <span
      className={styles.desk}
      data-state={state}
      data-pose={state === "reading" ? "typing" : "still"}
      style={{ "--h": `${size}px` } as CSSProperties}
    >
      {/* "needs" is the bot's raised-arm frame; the CSS swaps it for the
          still frame 0 (eyes open, hands down) when not working. */}
      <Bot
        color={HOUSE_COLOR}
        state={state === "reading" ? "working" : "needs"}
        seed="assistant"
        size={size}
        variant={HEADSET}
      />
      {state === "reading" && (
        <span
          className={styles.letters}
          role="img"
          aria-label="Checking Slack and Teams"
          title="Checking Slack and Teams"
        >
          <i style={{ backgroundImage: noteSheet() }} />
          <i style={{ backgroundImage: noteSheet() }} />
        </span>
      )}
      {(children || !hideLine) && (
        <span className={styles.text}>
          {children}
          {!hideLine && <span className={styles.line}>{deskLine(state)}</span>}
        </span>
      )}
    </span>
  );
}
