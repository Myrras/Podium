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
export interface RoomModel {
  project: ProjectInfo;
  rect: Rect; // world px, snapped to 40
  agents: ProcessInfo[];
  terminals: ProcessInfo[]; // [] when sections.terminals is off
  services: ProcessInfo[];
  needs: number; // agents and terminals that wait on the user
  working: number; // agents at work
  crashed: number; // crashed agents + crashed services
  lit: boolean; // an agent is working, or `needs` is above 0
  variants: Record<ProcessId, number>; // bot design per agent, unique in the room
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
