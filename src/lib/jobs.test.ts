import { describe, expect, it } from "vitest";

import type { JobId, JobSummary } from "../ipc/jobs";
import { asking, job, outgoing } from "../components/jobs/testJobs";
import { groupJobs, jobOfProcess, placeOf } from "./jobs";

const byId = (...list: JobSummary[]) =>
  Object.fromEntries(list.map((j) => [j.id, j])) as Record<JobId, JobSummary>;
const ids = (list: JobSummary[]) => list.map((j) => j.id);

describe("jobOfProcess", () => {
  it("finds the job of the agent in a process", () => {
    const jobs = byId(
      job({ id: "a", agent: { name: "Ada", processId: "p1" } }),
      job({ id: "b", agent: { name: "Bo", processId: "p2" } }),
    );
    expect(jobOfProcess(jobs, ["a", "b"], "p2")?.id).toBe("b");
    expect(jobOfProcess(jobs, ["a", "b"], "p9")).toBeUndefined();
  });

  it("takes the latest job when a process has two", () => {
    const jobs = byId(
      job({ id: "old", agent: { name: "Ada", processId: "p1" } }),
      job({ id: "new", agent: { name: "Ada", processId: "p1" } }),
    );
    // `order` is newest first.
    expect(jobOfProcess(jobs, ["new", "old"], "p1")?.id).toBe("new");
  });

  it("skips an id in order without a job", () => {
    const jobs = byId(
      job({ id: "a", agent: { name: "Ada", processId: "p1" } }),
    );
    expect(jobOfProcess(jobs, ["gone", "a"], "p1")?.id).toBe("a");
  });
});

describe("groupJobs", () => {
  it("puts the jobs in their groups", () => {
    const jobs = byId(
      asking({ id: "q" }),
      job({ id: "r", state: "ready" }),
      job({ id: "s", state: "starting" }),
      job({ id: "w", state: "working" }),
      job({ id: "d", state: "done" }),
    );
    const groups = groupJobs(jobs, ["d", "w", "s", "r", "q"]);
    expect(ids(groups.forYou)).toEqual(["q", "r"]);
    expect(ids(groups.underway)).toEqual(["w", "s"]);
    expect(ids(groups.done)).toEqual(["d"]);
  });

  it("counts what waits to be sent to a colleague as waiting for the user", () => {
    const jobs = byId(
      job({ id: "ask", outgoing: [outgoing({ kind: "question" })] }),
      job({
        id: "d",
        state: "done",
        outgoing: [outgoing({ state: "failed" })],
      }),
      job({ id: "sent", outgoing: [outgoing({ state: "sent" })] }),
      job({
        id: "on",
        state: "done",
        outgoing: [outgoing({ kind: "onIt", state: "failed" })],
      }),
    );
    const groups = groupJobs(jobs, ["on", "sent", "d", "ask"]);
    expect(ids(groups.forYou)).toEqual(["ask", "d"]);
    expect(ids(groups.underway)).toEqual(["sent"]);
    expect(ids(groups.done)).toEqual(["on"]);
  });

  it("lists questions first, each longest waiting first", () => {
    const jobs = byId(
      asking({ id: "n2" }),
      job({ id: "r2", state: "ready" }),
      asking({ id: "n1" }),
      job({ id: "r1", state: "ready" }),
    );
    // Newest update first: n2 is the latest, r1 the oldest.
    const groups = groupJobs(jobs, ["n2", "r2", "n1", "r1"]);
    expect(ids(groups.forYou)).toEqual(["n1", "n2", "r1", "r2"]);
  });

  it("keeps the order of each group as given by `order`", () => {
    const jobs = byId(
      job({ id: "x", state: "working" }),
      job({ id: "y", state: "working" }),
    );
    expect(ids(groupJobs(jobs, ["y", "x"]).underway)).toEqual(["y", "x"]);
  });

  it("skips an id in order without a job", () => {
    const jobs = byId(job({ id: "d", state: "done" }));
    const groups = groupJobs(jobs, ["gone", "d"]);
    expect(ids(groups.done)).toEqual(["d"]);
    expect(groups.forYou).toEqual([]);
    expect(groups.underway).toEqual([]);
  });
});

describe("placeOf", () => {
  it.each([
    ["Slack", "D012ABCDEF", "direct message"],
    ["slack", "G012ABCDEF", "group chat"],
    ["Slack", "C012ABCDEF", "channel"],
    ["Slack", "general", null],
    ["Teams", "19:a_b@unq.gbl.spaces", "direct message"],
    ["teams", "19:ab@thread.v2", "group chat"],
    ["Teams", "19:ab@thread.tacv2", "channel"],
    ["Teams", "D012ABCDEF", null],
  ])("reads %s %s", (source, conversation, place) => {
    expect(placeOf(source, conversation)).toBe(place);
  });
});
