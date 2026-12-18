import { InfiniteQueryObserver } from "@tanstack/react-query";
import { createMemoryHistory } from "@tanstack/react-router";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { consoleRouter } from "@/app/router";
import { Events } from "@/features/activity/events";
import { activity, pageSize } from "@/features/activity/queries";
import { me } from "@/features/me/queries";
import type { AuditAuditSummary } from "@/generated/types.gen";
import { harness, origin, success } from "./query-harness";

function event(index: number): AuditAuditSummary {
  return {
    eventId: `019b2e32-b800-7a1a-8c31-${index.toString().padStart(12, "0")}`,
    at: "2026-12-17T00:00:00.123456Z",
    actorKind: "local_operator",
    frontEnd: "cli",
    command: "user.grant_admin",
    outcome: "applied",
  };
}

function directory(instanceAdmin = true) {
  const context = harness();
  context.queryClient.setQueryData(me(context.api).queryKey, {
    result: {
      kind: "user",
      id: "u1",
      instanceAdmin,
      projects: [],
      organizations: [],
      readRequirements: [],
      writeRequirements: [],
    },
  });
  const router = consoleRouter(
    context,
    createMemoryHistory({ initialEntries: [import.meta.env.BASE_URL] }),
  );
  // Exercise client navigation with memory history. Server loads are independent.
  router.update({ ...router.options, origin, isServer: false });
  return { context, router };
}

it.each(["/activity", "/users", "/runtime"])(
  "blocks a member visit to %s before reading records",
  async (path) => {
    const { context, router } = directory(false);
    router.history.push(path);
    await router.load();
    expect(context.request).not.toHaveBeenCalled();
    expect(router.state.matches.some((match) => match.status === "notFound")).toBe(true);
    context.dispose();
  },
);

it("loads administrator activity only on its route and discards it on departure", async () => {
  const { context, router } = directory();
  context.request.mockImplementation(async () => success([]));
  await router.load();
  expect(context.request).toHaveBeenCalledOnce();
  router.history.push("/activity");
  await router.load();
  expect(context.request).toHaveBeenCalledTimes(2);
  const sent = context.request.mock.calls[1]?.[0];
  expect(sent?.url).toBe(`${origin}/console/api/v1/commands/audit.list`);
  expect(sent?.redirect).toBe("error");
  expect(sent?.cache).toBe("no-store");
  expect(router.state.matches.at(-1)?.loaderData).toBeUndefined();
  router.history.push("/");
  await router.load();
  expect(context.queryClient.getQueryState(activity(context.api).queryKey)).toBeUndefined();
  router.history.push("/activity");
  await router.load();
  expect(context.request).toHaveBeenCalledTimes(3);
  context.dispose();
});

it("pages from the last visible event, retains one page and resets to newest", async () => {
  const { queryClient, api, request, dispose } = harness();
  const options = activity(api);
  const items = Array.from({ length: pageSize * 2 }, (_, index) => event(pageSize * 2 - index));
  const first = items.slice(0, pageSize + 1);
  const last = items.slice(pageSize);
  request
    .mockResolvedValueOnce(success(first))
    .mockResolvedValueOnce(success(last))
    .mockResolvedValueOnce(success([]));
  await queryClient.fetchInfiniteQuery(options);
  const observer = new InfiniteQueryObserver(queryClient, options);
  const unsubscribe = observer.subscribe(() => {});
  try {
    expect(observer.getCurrentResult().data).toEqual(items.slice(0, pageSize));
    expect(observer.getCurrentResult().hasNextPage).toBe(true);
    const older = await observer.fetchNextPage();
    expect(older.data).toEqual(last);
    expect(queryClient.getQueryData(options.queryKey)).toMatchObject({ pages: [{ result: last }] });
    expect(older.hasNextPage).toBe(false);
    const limit = pageSize + 1;
    expect(await request.mock.calls[0]?.[0].json()).toEqual({ limit });
    expect(await request.mock.calls[1]?.[0].json()).toEqual({
      after: items[pageSize - 1]?.eventId,
      limit,
    });
    await queryClient.resetQueries({ queryKey: options.queryKey, exact: true });
    expect(await request.mock.calls[2]?.[0].json()).toEqual({ limit });
    expect(observer.getCurrentResult().data).toEqual([]);
    expect(request).toHaveBeenCalledTimes(3);
  } finally {
    unsubscribe();
    dispose();
  }
});

it("displays the safe summary and a fallback for retired commands", () => {
  const item = { ...event(1), command: null, actorId: "private account" };
  const markup = renderToStaticMarkup(<Events events={[item]} />);
  expect(markup).toContain("Unknown or retired command");
  expect(markup).toContain("Local operator · CLI");
  expect(markup).toContain("applied");
  expect(markup).toContain(item.at);
  expect(markup).not.toContain(item.actorId);
  expect(markup).not.toContain(item.eventId);
  expect(renderToStaticMarkup(<Events events={[]} />)).toContain("No management activity");
});

it.each([{ eventId: "private cursor" }, { actorKind: "private name" }, { at: "invalid" }])(
  "rejects malformed activity with a safe error",
  async (invalid) => {
    const { request, api, queryClient } = harness();
    request.mockResolvedValueOnce(success([{ ...event(1), ...invalid }]));
    const options = activity(api);
    await expect(queryClient.fetchInfiniteQuery(options)).rejects.toThrow(
      "Invalid console response",
    );
    expect(queryClient.getQueryData(options.queryKey)).toBeUndefined();
  },
);

it("clears activity when a stale page refresh finds access revoked", async () => {
  const { request, api, queryClient, expired } = harness();
  request
    .mockResolvedValueOnce(success([event(1)]))
    .mockResolvedValueOnce(new Response("private details", { status: 403 }));
  const options = activity(api);
  await queryClient.fetchInfiniteQuery(options);
  await queryClient.invalidateQueries({ queryKey: options.queryKey });
  await expect(queryClient.fetchInfiniteQuery(options)).rejects.toThrow("Console access");
  expect(expired).toHaveBeenCalledWith(403);
  expect(queryClient.getQueryCache().getAll()).toHaveLength(0);
  expect(request).toHaveBeenCalledTimes(2);
});

it("cancels a pending activity loader if navigation is abandoned", async () => {
  const { context, router } = directory();
  const pending = Promise.withResolvers<Request>();
  const response = Promise.withResolvers<Response>();
  context.request.mockResolvedValueOnce(success([])).mockImplementationOnce((req) => {
    pending.resolve(req);
    return response.promise;
  });
  await router.load();
  router.history.push("/activity");
  const loading = router.load();
  const request = await pending.promise;
  router.history.push("/");
  await router.load();
  response.resolve(success([event(1)]));
  await loading;
  expect(request.signal.aborted).toBe(true);
  expect(context.queryClient.getQueryState(activity(context.api).queryKey)).toBeUndefined();
  context.dispose();
});

it("refuses redirects without retrying or disclosing the response", async () => {
  const { request, api, queryClient } = harness();
  request.mockResolvedValueOnce(
    new Response("private details", { status: 302, headers: { Location: "/other" } }),
  );
  await expect(queryClient.fetchInfiniteQuery(activity(api))).rejects.toThrow(
    "Could not load console data",
  );
  expect(request).toHaveBeenCalledOnce();
});

it("validates the activity cursor before sending a request", async () => {
  const { request, api, queryClient } = harness();
  const options = activity(api);
  await expect(
    queryClient.fetchInfiniteQuery({
      ...options,
      initialPageParam: { body: { after: "bad cursor" } },
    }),
  ).rejects.toThrow("Could not load console data");
  expect(request).not.toHaveBeenCalled();
});

it("retries an unavailable feed from the route without rereading projects", async () => {
  const { context, router } = directory();
  context.request
    .mockResolvedValueOnce(success([]))
    .mockResolvedValueOnce(new Response("private details", { status: 503 }))
    .mockResolvedValueOnce(success([event(1)]));
  await router.load();
  router.history.push("/activity");
  await router.load();
  const failed = router.state.matches.at(-1);
  expect(failed?.status).toBe("error");
  expect(failed?.error).toMatchObject({ message: "Could not load console data" });
  await router.invalidate();
  expect(router.state.matches.at(-1)?.status).toBe("success");
  expect(context.request.mock.calls.map(([req]) => req.url.split("/").at(-1))).toEqual([
    "project.list",
    "audit.list",
    "audit.list",
  ]);
  context.dispose();
});
