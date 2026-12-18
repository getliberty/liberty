import { createMemoryHistory } from "@tanstack/react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import { consoleRouter } from "@/app/router";
import { askedRows, listPage } from "@/features/paging";
import { datasets, members, project, projects } from "@/features/projects/queries";
import { Route as projectBoundary } from "@/routes/projects.$projectId";
import { harness, origin, success } from "./query-harness";

const row = {
  id: "p1",
  displayName: "Documentation",
  organizationId: "team",
  contentMcpPolicy: "drafts",
};
const standing = {
  kind: "user",
  id: "operator",
  instanceAdmin: true,
  organizations: [],
  projects: [
    {
      project: "p1",
      roles: ["editor"],
      assignableRoles: ["editor", "viewer"],
      reads: [],
      writes: [],
    },
  ],
  readRequirements: [],
  writeRequirements: [],
};

/** What a read answers in these route tests: the project, the signed-in person, or an empty page. */
function answerOf(url: string) {
  if (url.endsWith("project.get")) return row;
  if (url.endsWith("project.overview")) return { contentMcpPolicy: "drafts" };
  if (url.endsWith("principal.me")) return standing;
  return [];
}

afterEach(() => vi.restoreAllMocks());

describe("one cache per authenticated console", () => {
  it("shares in-flight and fresh data between route preload and render", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(success([row]));
    const preload = () => queryClient.ensureInfiniteQueryData(projects(api));
    const [first, second] = await Promise.all([preload(), preload()]);
    expect(first).toBe(second);
    expect(await preload()).toBe(first);
    expect(request).toHaveBeenCalledTimes(1);
    const sent = request.mock.calls[0]?.[0];
    expect(sent?.url).toBe(`${origin}/console/api/v1/commands/project.list`);
    expect(sent?.method).toBe("POST");
    expect(sent?.credentials).toBe("same-origin");
    expect(sent?.cache).toBe("no-store");
    expect(sent?.redirect).toBe("error");
    expect(sent?.headers.has("authorization")).toBe(false);
    expect(sent?.headers.get("x-liberty-console")).toBe("1");
  });

  it("forwards the last shown dataset name, retains its project and stops on a short page", async () => {
    const { queryClient, api, request } = harness();
    const full = Array.from({ length: askedRows() }, (_, n) => ({
      name: `d${String(n).padStart(2, "0")}`,
      aclMode: "private",
    }));
    request
      .mockResolvedValueOnce(success(full))
      .mockResolvedValueOnce(success([{ name: "zz", aclMode: "public" }]));
    const result = await queryClient.fetchInfiniteQuery({ ...datasets(api, "p1"), pages: 3 });
    expect(result.pages).toHaveLength(2);
    expect(request).toHaveBeenCalledTimes(2);
    expect(await request.mock.calls[1]?.[0].json()).toEqual({
      project: "p1",
      after: full[listPage - 1]?.name,
      limit: askedRows(),
    });
    expect(datasets(api, "p1").queryKey).not.toEqual(datasets(api, "p2").queryKey);
  });

  it("never reuses a previous account's project or accepts a malformed response", async () => {
    const a = harness();
    const b = harness();
    a.request.mockResolvedValueOnce(success(row));
    await a.queryClient.fetchQuery(project(a.api, "p1"));
    b.request.mockResolvedValueOnce(success({ id: "p1" }));
    await expect(b.queryClient.fetchQuery(project(b.api, "p1"))).rejects.toThrow(
      "Invalid console response",
    );
    expect(b.queryClient.getQueryCache().getAll()[0]?.state.data).toBeUndefined();
  });

  it.each([401, 403])("drops cached data on HTTP %i, without retries", async (status) => {
    const { queryClient, api, request, expired } = harness();
    request
      .mockResolvedValueOnce(success(row))
      .mockResolvedValueOnce(new Response("private details", { status }));
    await queryClient.fetchQuery(project(api, "p1"));
    await expect(queryClient.fetchQuery(project(api, "p2"))).rejects.toThrow("Console access");
    expect(expired).toHaveBeenCalledWith(status);
    expect(queryClient.getQueryCache().getAll()).toHaveLength(0);
    expect(request).toHaveBeenCalledTimes(2);
  });

  it("aborts pending reads on logout and rejects new work from old routes", async () => {
    const { queryClient, api, request, dispose } = harness();
    request.mockImplementationOnce(
      (req) =>
        new Promise((_resolve, reject) => {
          req.signal.addEventListener("abort", () => reject(req.signal.reason), { once: true });
        }),
    );
    const result = queryClient.fetchQuery(project(api, "p1"));
    const rejected = expect(result).rejects.toThrow();
    await vi.waitFor(() => expect(request).toHaveBeenCalledOnce());
    dispose();
    await rejected;
    expect(request.mock.calls[0]?.[0].signal.aborted).toBe(true);
    await expect(queryClient.fetchQuery(project(api, "p2"))).rejects.toThrow();
    expect(request).toHaveBeenCalledOnce();
  });
});

it("prevents a changed cookie from combining projects from two sessions", async () => {
  const { queryClient, api, request, expired } = harness();
  request
    .mockResolvedValueOnce(success(row))
    .mockResolvedValueOnce(
      Response.json({ result: [] }, { headers: { "X-Liberty-Session": "other" } }),
    );
  await queryClient.fetchQuery(project(api, "p1"));
  await expect(queryClient.fetchInfiniteQuery(projects(api))).rejects.toThrow("Console access");
  expect(expired).toHaveBeenCalledOnce();
  expect(queryClient.getQueryCache().getAll()).toHaveLength(0);
});

it("rejects malformed project IDs before sending and redacts transport errors", async () => {
  const { queryClient, api, request } = harness();
  await expect(queryClient.fetchQuery(project(api, "bad/path"))).rejects.toThrow(
    "Could not load console data",
  );
  expect(request).not.toHaveBeenCalled();
  request.mockRejectedValueOnce(new Error("private diagnostic"));
  await expect(queryClient.fetchQuery(project(api, "p1"))).rejects.toThrow(
    "Could not load console data",
  );
});

it("reuses route data on navigation and requests both details in parallel", async () => {
  const context = harness();
  const router = consoleRouter(
    context,
    createMemoryHistory({ initialEntries: [import.meta.env.BASE_URL] }),
  );
  context.request.mockResolvedValueOnce(success([row]));
  await router.load();
  expect(router.state.matches.at(-1)?.status).toBe("success");
  expect(context.request).toHaveBeenCalledOnce();
  const gate = Promise.withResolvers<void>();
  context.request.mockImplementation(async (req) => {
    await gate.promise;
    return success(answerOf(req.url));
  });
  router.history.push("/projects/p1");
  const navigate = router.load();
  await vi.waitFor(() => expect(context.request).toHaveBeenCalledTimes(3));
  gate.resolve();
  await navigate;
  expectProjectReady(router);
  router.history.push("/");
  await router.load();
  expect(context.request).toHaveBeenCalledTimes(3);
  context.dispose();
});

it.each(["other", "active"])("checks session stamp %s on a refused command", async (stamp) => {
  const { request, queryClient, api, expired } = harness();
  request
    .mockResolvedValueOnce(success(row))
    .mockResolvedValueOnce(
      new Response(null, { status: 404, headers: { "X-Liberty-Session": stamp } }),
    );
  await queryClient.fetchQuery(project(api, "p1"));
  await expect(queryClient.fetchQuery(project(api, "p2"))).rejects.toThrow();
  expect(expired).toHaveBeenCalledTimes(stamp === "active" ? 0 : 1);
  expect(queryClient.getQueryData(project(api, "p1").queryKey)).toEqual(
    stamp === "active" ? { result: row } : undefined,
  );
});

// Both child routes share the project layout's error and not-found boundary.
function projectStatus(router: ReturnType<typeof consoleRouter>) {
  return router.state.matches.find((match) => match.routeId === projectBoundary.id)?.status;
}

function expectProjectReady(router: ReturnType<typeof consoleRouter>) {
  expect(router.state.matches.map((match) => match.status)).toEqual([
    "success",
    "success",
    "success",
  ]);
}

function projectRoute(projectId: string) {
  const context = harness();
  const router = consoleRouter(
    context,
    createMemoryHistory({ initialEntries: [`${import.meta.env.BASE_URL}projects/${projectId}`] }),
  );
  return { ...context, router };
}

it.each(["bad-id", "bad-id/members"])("rejects %s before starting loaders", async (path) => {
  const { router, request } = projectRoute(path);
  await router.load();
  expect(request).not.toHaveBeenCalled();
  expect(projectStatus(router)).toBe("notFound");
});

it.each([
  ["project.get", "p1", 2],
  ["project.overview", "p1", 2],
  ["dataset.list", "p1/datasets", 2],
  ["role.list", "p1/members", 4],
  ["member.list", "p1/members", 4],
  ["principal.me", "p1/members", 4],
  ["invite.list", "p1/invitations", 4],
  ["role.list", "p1/invitations", 4],
  ["principal.me", "p1/invitations", 4],
  ["access_request.list", "p1/access-requests", 4],
  ["principal.me", "p1/access-requests", 4],
  ["token.list", "p1/tokens", 4],
  ["role.list", "p1/tokens", 4],
  ["principal.me", "p1/tokens", 4],
  ["cors.list", "p1/cors", 2],
] as const)("uses not-found navigation for a refused %s", async (name, path, count) => {
  const { router, request, expired } = projectRoute(path);
  request.mockImplementation(async (req) => {
    if (req.url.endsWith(name)) return new Response(null, { status: 404 });
    return success(answerOf(req.url));
  });
  await router.load();
  expect(projectStatus(router)).toBe("notFound");
  expect(expired).not.toHaveBeenCalled();
  expect(request).toHaveBeenCalledTimes(count);
});

it("retries a failed project read without repeating fresh dataset reads", async () => {
  const { router, request } = projectRoute("p1/datasets");
  request
    .mockResolvedValueOnce(new Response(null, { status: 503 }))
    .mockResolvedValueOnce(success([]))
    .mockResolvedValueOnce(success(row));
  await router.load();
  expect(projectStatus(router)).toBe("error");
  await router.invalidate();
  expectProjectReady(router);
  expect(request).toHaveBeenCalledTimes(3);
  expect(request.mock.calls[2]?.[0].url).toMatch(/project\.get$/);
});

it("loads membership and role data only for the access view", async () => {
  const { router, request } = projectRoute("p1/members");
  request.mockImplementation(async (req) => {
    if (req.url.endsWith("project.get")) return success(row);
    if (req.url.endsWith("role.list"))
      return success([{ name: "editor", title: "Editor", appliesToRobots: true }]);
    if (req.url.endsWith("member.list")) return success([{ userId: "alice", roleName: "editor" }]);
    if (req.url.endsWith("principal.me")) return success(standing);
    throw new Error("Unrelated project data requested");
  });
  await router.load();
  expectProjectReady(router);
  expect(request.mock.calls.map(([req]) => req.url.split("/").at(-1)).sort()).toEqual([
    "member.list",
    "principal.me",
    "project.get",
    "role.list",
  ]);
  for (const [req] of request.mock.calls) {
    const own = req.url.endsWith("principal.me");
    const paged = req.url.endsWith("member.list") && { limit: askedRows() };
    expect(await req.json()).toEqual(own ? {} : { project: "p1", ...paged });
  }
});

it("reads one short page of direct members, retaining custom roles, without an empty request", async () => {
  const { queryClient, api, request } = harness();
  const page = [{ userId: "alice", roleName: "custom" }];
  request.mockResolvedValueOnce(success(page));
  const options = members(api, "p1");
  expect(options.queryKey).not.toEqual(members(api, "p2").queryKey);
  const result = await queryClient.fetchInfiniteQuery({ ...options, pages: 3 });
  expect(result.pages).toEqual([{ result: page }]);
  expect(request).toHaveBeenCalledOnce();
  expect(await request.mock.calls[0]?.[0].json()).toEqual({ project: "p1", limit: askedRows() });
});
