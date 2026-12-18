// @vitest-environment happy-dom
import { QueryClientProvider } from "@tanstack/react-query";
import { expect, it } from "vitest";
import { BackupStatus } from "@/features/metrics/backup";
import { Retained } from "@/features/metrics/retained";
import type { InstanceHistoryStatus } from "@/generated/types.gen";
import { choose, mount, settle, typeInto } from "./console-dom";
import { harness, success } from "./query-harness";

async function openHistory(status: InstanceHistoryStatus) {
  const { queryClient, api, request } = harness();
  const values = [null, 0, 0.08, null, 0.12];
  const points = values.map((value, i) => ({ at: Date.UTC(2026, 11, 1, i * 6) / 1000, value }));
  request.mockResolvedValueOnce(
    success({ status, points: status === "ready" ? points : [], stepSeconds: 21600 }),
  );
  const chosen: string[] = [];
  await mount(
    <QueryClientProvider client={queryClient}>
      <Retained
        api={api}
        metric="latency"
        window="month"
        choose={(metric) => chosen.push(metric)}
      />
    </QueryClientProvider>,
  );
  return { chosen, request };
}

it("uses the typed monthly query, preserves zeros, splits gaps and keeps units", async () => {
  const { request, chosen } = await openHistory("ready");
  await settle(() => expect(document.body.textContent).toContain("120 ms"));
  const sent = request.mock.calls[0]?.[0];
  expect(sent?.url).toMatch(/instance\.metrics_history$/);
  expect(await sent?.json()).toEqual({ metric: "latency", window: "month" });
  expect(document.body.textContent).toContain("3 of 5 readings");
  expect(document.body.textContent).toContain("6h intervals");
  expect(document.querySelectorAll("polyline")).toHaveLength(2);
  expect(document.querySelector("input[type=range]")?.getAttribute("max")).toBe("4");
  await choose(document.querySelector("select"), "poolWait");
  expect(chosen).toEqual(["poolWait"]);
});

it.each([
  ["disabled", "History is off"],
  ["unavailable", "History is unavailable"],
] as const)("distinguishes %s from a zero", async (status, message) => {
  await openHistory(status);
  await settle(() => expect(document.body.textContent).toContain(message));
  expect(document.querySelector("polyline")).toBeNull();
});

it("inspects zeros and gaps with identical chart and accessible values", async () => {
  await openHistory("ready");
  await settle(() => expect(document.body.textContent).toContain("120 ms"));
  const range = document.querySelector('input[type="range"]');
  if (!(range instanceof HTMLInputElement)) throw new Error("Missing history inspector");
  for (const [index, value] of [
    ["1", "0 ms"],
    ["3", "No reading"],
    ["4", "120 ms"],
  ] as const) {
    await typeInto(range, index);
    expect(range.getAttribute("aria-valuetext")).toContain(value);
    expect(document.querySelector(".history-tip strong")?.textContent).toBe(value);
  }
});

it.each([
  ["completed", "Backup completed", null],
  ["running", "Backup started", null],
  ["failed", "Backup failed", "Check the backup job log."],
  ["unavailable", "Backup status unavailable", "Check the status file and its permissions."],
] as const)("shows accurate backup state and timing for %s", async (state, label, help) => {
  const startedAt = state === "unavailable" ? null : "2026-12-01T10:00:00Z";
  const completedAt = state === "completed" ? "2026-12-01T10:05:00Z" : null;
  await mount(<BackupStatus report={{ state, startedAt, completedAt }} />);
  expect(document.body.textContent).toContain(label);
  expect(document.querySelector("time")?.dateTime ?? null).toBe(completedAt ?? startedAt);
  if (help) expect(document.body.textContent).toContain(help);
  else expect(document.body.textContent).not.toContain("Check");
});
