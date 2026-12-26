import type { JobId, JobSummary } from "../../ipc/jobs";
import type {
  ProcessId,
  ProcessInfo,
  ProjectId,
  ProjectInfo,
  ScratchpadId,
  TodoId,
} from "../../ipc/types";

export type FloorMode = "project" | "floor";
export type DeskState = "working" | "needs" | "idle" | "ended" | "crashed";
export type FixtureKind =
  "todos" | "scratchpads" | "services" | "commands" | "menu" | "worktrees";
export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}
export interface Size {
  w: number;
  h: number;
}
export interface Camera {
  x: number;
  y: number;
  z: number;
}
/** An agent, the job it works on, or a job without a running agent. */
export type DeskModel =
  | { process: ProcessInfo; job: JobSummary | null }
  | { process: null; job: JobSummary };
/** The stand-in project of the room for jobs without one. */
export const OFFICE: ProjectInfo = {
  id: "podium:front-office",
  name: "Front office",
  root: "podium:front-office",
  iconInitials: "FO",
  configError: null,
  renamed: false,
  sections: {
    todos: false,
    terminals: false,
    worktrees: false,
    scratchpads: false,
    issues: false,
  },
  color: null,
  nativeInWslMode: false,
};
export interface RoomModel {
  project: ProjectInfo;
  rect: Rect; // world px, snapped to 40
  desks: DeskModel[]; // agents and jobs, in the order they stand; the terminals follow
  marks: number[]; // the desks with a "?" mark
  agents: ProcessInfo[]; // all of them, also one whose finished job cleared its desk
  terminals: ProcessInfo[]; // [] when sections.terminals is off
  services: ProcessInfo[];
  needs: number; // desks and terminals that wait on the user
  working: number; // agents at work
  crashed: number; // crashed agents + crashed services
  lit: boolean; // an agent is working, or `needs` is above 0
  variants: Record<ProcessId | JobId, number>; // bot design per desk, unique in the room
}
export interface FloorPopover {
  projectId: ProjectId;
  kind: FixtureKind;
  itemId: string | null;
}
export interface AgentModalRequest {
  projectId: ProjectId;
  todoIds?: TodoId[];
  initialName?: string;
}
export interface ScratchpadAgentModalRequest {
  projectId: ProjectId;
  scratchpadIds: ScratchpadId[];
  initialName?: string;
}
