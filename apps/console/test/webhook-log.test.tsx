import { QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AttemptList, DeliveryLog } from "@/features/webhooks/delivery-log";
import {
  logPage,
  messageAttempts,
  messagePage,
  refreshDeliveries,
} from "@/features/webhooks/queries";
import type { HookDeliveryAttempt, HookHook, HookMessage } from "@/generated/types.gen";
import { bare } from "./markup";
import { harness } from "./query-harness";

const hook = { id: "h1", project: "p1", name: "Rebuild" } as HookHook;
const now = Date.parse("2026-12-18T12:00:00Z");

function message(n: number, status: string, resultCode: number | null): HookMessage {
  return {
    id: `m${n}`,
    project: "p1",
    dataset: "production",
    createdAt: "2026-12-18T11:00:00Z",
    failureCount: status === "failure" ? 3 : 0,
    payload: '{"secret-ish":"payload"}',
    resultCode,
    status,
  };
}

function rendered(node: React.ReactNode, queryClient: ReturnType<typeof harness>["queryClient"]) {
  return bare(
    renderToStaticMarkup(<QueryClientProvider client={queryClient}>{node}</QueryClientProvider>),
  );
}

describe("the delivery log", () => {
  it("refreshes messages and attempt histories only for the open hook", async () => {
    const { queryClient, api } = harness();
    const keys = [
      messagePage(api, "p1", "h1", 0).queryKey,
      messageAttempts(api, "p1", "h1").queryKey,
      messageAttempts(api, "p1", "h1", "m1").queryKey,
      messageAttempts(api, "p1", "h2").queryKey,
      messagePage(api, "p2", "h1", 0).queryKey,
    ];
    for (const key of keys) queryClient.setQueryData(key, { result: [] });
    await refreshDeliveries(queryClient, api, "p1", "h1");
    expect(keys.map((key) => queryClient.getQueryState(key)?.isInvalidated)).toEqual([
      true,
      true,
      true,
      false,
      false,
    ]);
  });
  it("lists a page of messages with their status, code and failures, and offers older ones", () => {
    const { queryClient, api } = harness();
    const page = [
      message(0, "failure", 500),
      message(1, "success", 200),
      ...Array.from({ length: logPage - 1 }, (_, n) => message(n + 2, "queued", null)),
    ];
    queryClient.setQueryData(messagePage(api, "p1", "h1", 0).queryKey, { result: page });
    const shown = rendered(<DeliveryLog api={api} hook={hook} />, queryClient);
    expect(shown).toContain('<section aria-label="Delivery log of Rebuild">');
    expect(shown).toContain('<span data-tone="destructive">Failed</span><code>500</code>');
    expect(shown).toContain("3 failed attempts");
    expect(shown).toContain('<span data-tone="success">Delivered</span><code>200</code>');
    expect(shown.split("<li>")).toHaveLength(logPage + 1);
    expect(shown).toContain(">Older</button>");
    expect(shown).not.toContain(">Newer</button>");
    expect(shown).not.toContain("payload");
  });

  it("counts only the latest unbroken failures and removes the warning on recovery", () => {
    const { queryClient, api } = harness();
    const key = messageAttempts(api, "p1", "h1").queryKey;
    expect(key[0].body).toEqual({ project: "p1", hook: "h1", limit: logPage });
    const attempt: HookDeliveryAttempt = {
      id: "a1",
      project: "p1",
      hook: "h1",
      message: "m1",
      createdAt: "2026-12-18T11:59:00Z",
      updatedAt: "2026-12-18T11:59:01Z",
      failureReason: "http",
      resultCode: 401,
      resultBody: "sensitive",
      duration: 18,
    };
    const success = { ...attempt, failureReason: null, resultCode: 200 };
    const log = () => rendered(<DeliveryLog api={api} hook={hook} />, queryClient);
    queryClient.setQueryData(key, { result: [attempt, attempt, success, attempt] });
    expect(log()).toContain("Last 2 attempts failed");
    expect(log()).toContain("HTTP error 401");
    expect(log()).toContain("Check authorization headers");
    expect(log()).toContain("18 ms");
    expect(log()).not.toContain("sensitive");
    queryClient.setQueryData(key, { result: [success, attempt, attempt] });
    expect(log()).not.toContain("attempts failed");
  });

  it("says when nothing has been delivered and offers no paging", () => {
    const { queryClient, api } = harness();
    queryClient.setQueryData(messagePage(api, "p1", "h1", 0).queryKey, { result: [] });
    const shown = rendered(<DeliveryLog api={api} hook={hook} />, queryClient);
    expect(shown).toContain("Nothing has been delivered yet.");
    expect(shown).not.toContain("Older");
  });

  it("shows each attempt's outcome, status code, duration and time, and the response start", () => {
    const { queryClient, api } = harness();
    const attempt = {
      id: "a1",
      project: "p1",
      hook: "h1",
      message: "m0",
      createdAt: "2026-12-18T11:59:00Z",
      updatedAt: "2026-12-18T11:59:01Z",
    };
    queryClient.setQueryData(messageAttempts(api, "p1", "h1", "m0").queryKey, {
      result: [
        {
          ...attempt,
          id: "a2",
          failureReason: "timeout",
          resultCode: null,
          resultBody: null,
          duration: 30000,
        },
        { ...attempt, failureReason: "http", resultCode: 503, resultBody: "busy", duration: 41 },
      ],
    });
    const shown = rendered(
      <AttemptList api={api} hook={hook} message={message(0, "failure", 503)} now={now} />,
      queryClient,
    );
    expect(shown).toContain("<span>Timed out</span><code>no response</code><span>30000 ms</span>");
    expect(shown).toContain("<span>HTTP error</span><code>503</code><span>41 ms</span>");
    expect(shown).toContain('dateTime="2026-12-18T11:59:00Z"');
    expect(shown).toContain(">1 minute ago</time>");
    expect(shown).toContain("<summary>Response start</summary><pre>busy</pre>");
  });
});
