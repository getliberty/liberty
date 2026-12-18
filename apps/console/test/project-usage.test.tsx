// @vitest-environment happy-dom
import { expect, it } from "vitest";
import { average, reading } from "@/features/metrics/series";
import { usageCsv } from "@/features/usage/export";
import type { InstanceHistoryResult } from "@/generated/types.gen";
import { click, openConsole, settle } from "./console-dom";
import { projectStanding, success } from "./query-harness";

function series(values: (number | null)[], start = 0, stepSeconds = 60): InstanceHistoryResult {
  return {
    status: "ready",
    stepSeconds,
    points: values.map((value, i) => ({ at: start + i * stepSeconds, value })),
  };
}
const project = {
  id: "p1",
  organizationId: "acme",
  displayName: "Site",
  contentMcpPolicy: "drafts",
};
async function openUsage(
  allowed: boolean,
  page = "projects/p1/usage",
  prior = series([1, 4, 10], 0, 43200),
  current = series([0, null, 2], 86400, 43200),
) {
  const standing = projectStanding(["project.get", "project.overview", "project.usage"]);
  if (!allowed) standing.projects[0]?.reads.pop();
  return openConsole(page, async (request) => {
    if (request.url.endsWith("principal.me")) return success(standing);
    if (request.url.endsWith("project.get")) return success(project);
    if (request.url.endsWith("project.list")) return success([project]);
    if (request.url.endsWith("project.overview"))
      return success({
        contentMcpPolicy: "drafts",
        tokens: 0,
        storage: {
          datasets: 12,
          documents: { value: 10000, capped: true },
          assets: { value: 324, capped: false },
          originalBytes: 5242880,
        },
        members: { direct: 2, pendingInvitations: 1, pendingAccessRequests: 0 },
        datasets: [
          {
            name: "production",
            headSeq: null,
            lastCommitAt: null,
            documents: { value: 10000, capped: true },
            unsequenced: { value: 0, capped: false },
            oldestUnsequencedAt: null,
          },
        ],
      });
    if (request.url.endsWith("project.usage")) {
      const { previous } = await request.clone().json();
      return success(previous ? prior : current);
    }
    return success([]);
  });
}
const main = () => document.querySelector("main");
const requests = (calls: [Request][]) =>
  calls.filter(([request]) => request.url.endsWith("project.usage"));
async function compare() {
  await click(
    [...document.querySelectorAll("main button")].find((button) =>
      button.textContent?.includes("Compare with previous"),
    ),
  );
}

it("keeps storage visible when metrics are disconnected", async () => {
  await openUsage(true, undefined, undefined, { ...series([]), status: "disabled" });
  await settle(() => expect(main()?.textContent).toContain("connect Prometheus"));
  expect(main()?.textContent).toContain("Project storage");
  expect(main()?.textContent).not.toContain("Compare with previous");
});

it("displays outgoing bandwidth separately from downstream cache traffic", async () => {
  const { request } = await openUsage(true, undefined, undefined, series([1024, 3072]));
  await settle(() => expect(main()?.textContent).toContain("Export CSV"));
  await click(
    [...document.querySelectorAll("main button")].find(
      (button) => button.textContent === "Bandwidth",
    ),
  );
  await settle(() => expect(main()?.textContent).toContain("2.0 KiB/s"));
  expect(main()?.textContent).toContain("CDN cache");
  expect(await requests(request.mock.calls)[1]?.[0].json()).toMatchObject({
    metric: "responseBytes",
  });
});

it("reports partial previous coverage without overlaying a shifted cache entry", async () => {
  await openUsage(true, undefined, series([1, null, 9], 60, 43200));
  await settle(() => expect(main()?.textContent).toContain("Export CSV"));
  await compare();
  await settle(() => expect(main()?.textContent).toContain("Time windows shifted"));
  expect(main()?.textContent).toContain("Previously 5/s · 2 of 3 readings");
  expect(main()?.querySelector("polyline[stroke-dasharray]")).toBeNull();
});

it("flags missing previous retention without inventing a comparison", async () => {
  await openUsage(true, undefined, series([null, null, null], 0, 43200));
  await settle(() => expect(main()?.textContent).toContain("Export CSV"));
  await compare();
  await settle(() => expect(main()?.textContent).toContain("No previous readings"));
  expect(main()?.textContent).not.toContain("Previously");
});

it("uses the project grant for the usage page without instance administration", async () => {
  const { request } = await openUsage(true);
  await settle(() => expect(main()?.textContent).toContain("Export CSV"));
  expect(main()?.textContent).toContain("10,000+");
  expect(main()?.textContent).toContain("Direct members");
  expect(main()?.textContent).toContain("Datasets12");
  expect(main()?.textContent).toContain("Unique assets324");
  expect(main()?.textContent).toContain("Original size5.0 MiB");
  expect(main()?.textContent).not.toContain("Enabled webhooks");
  const calls = requests(request.mock.calls);
  expect(calls).toHaveLength(1);
  expect(await calls[0]?.[0].json()).toEqual({ project: "p1", window: "day", metric: "requests" });
  await compare();
  await settle(() => expect(main()?.textContent).toContain("Previously 5/s"));
  expect(main()?.querySelectorAll("polyline[stroke-dasharray]")).toHaveLength(1);
  expect(main()?.querySelector("input[type=range]")?.getAttribute("aria-valuetext")).toContain(
    "Previous · 10/s",
  );
  expect(await requests(request.mock.calls)[1]?.[0].json()).toEqual({
    project: "p1",
    window: "day",
    metric: "requests",
    previous: true,
  });
  await click(
    [...document.querySelectorAll("main button")].find((button) => button.textContent === "30d"),
  );
  await settle(() => expect(requests(request.mock.calls)).toHaveLength(4));
  await settle(() => expect(main()?.textContent).toContain("Previously 5/s"));
  expect(await requests(request.mock.calls)[2]?.[0].json()).toMatchObject({
    project: "p1",
    window: "month",
  });
});

it("blocks denied direct visits without querying project history", async () => {
  const { request } = await openUsage(false);
  await settle(() => expect(main()?.textContent).toContain("Needs the administrator role"));
  expect(requests(request.mock.calls)).toHaveLength(0);
});

it.each([true, false])(
  "shows the usage summary only with project.usage grant %s",
  async (allowed) => {
    const { request } = await openUsage(allowed, "projects/p1");
    await settle(() => expect(main()?.textContent).toContain("production"));
    if (allowed) await settle(() => expect(main()?.textContent).toContain("1/s average"));
    else expect(main()?.textContent).not.toContain("View usage");
    expect(requests(request.mock.calls)).toHaveLength(allowed ? 1 : 0);
  },
);

it("exports UTC sample times, raw units, zero and missing readings distinctly", () => {
  const now = series([0, null, 2]);
  expect(reading(0.25, "bytesRate")).toBe("0.25 B/s");
  expect(average(now.points)).toBe(1);
  expect(average(series([null]).points)).toBeNull();
  expect(usageCsv("responseBytes", now)).toContain("responseBytes,bytes_per_second,2");
  const csv = usageCsv("latency", now, series([1]));
  expect(csv).toContain("current,1970-01-01T00:00:00.000Z,latency,seconds,0\r\n");
  expect(csv).toContain("current,1970-01-01T00:01:00.000Z,latency,seconds,\r\n");
  expect(csv).toContain("previous,1970-01-01T00:00:00.000Z,latency,seconds,1\r\n");
});
