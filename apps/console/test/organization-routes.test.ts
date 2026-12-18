import { createMemoryHistory } from "@tanstack/react-router";
import { expect, it } from "vitest";
import { consoleRouter } from "@/app/router";
import { organizationMembers } from "@/features/organizations/queries";
import { askedRows, listPage, shownPages } from "@/features/paging";
import { Route as organizationBoundary } from "@/routes/organizations.$orgId";
import { harness, success } from "./query-harness";

const acme = { id: "acme", name: "Acme", slug: null };
const standing = {
  kind: "user",
  id: "operator",
  instanceAdmin: true,
  organizations: [
    {
      organization: "acme",
      roles: ["administrator"],
      assignableRoles: ["administrator", "member"],
      reads: [],
      projectReads: [],
      writes: [],
      projectWrites: [],
    },
  ],
  projects: [],
  readRequirements: [],
  writeRequirements: [],
};

function answerOf(url: string) {
  if (url.endsWith("org.get")) return acme;
  if (url.endsWith("principal.me")) return standing;
  return [];
}

function organizationRoute(path: string) {
  const context = harness();
  const router = consoleRouter(
    context,
    createMemoryHistory({ initialEntries: [`${import.meta.env.BASE_URL}organizations/${path}`] }),
  );
  return { ...context, router };
}

// Both child routes share the organization layout's error and not-found boundary.
function organizationStatus(router: ReturnType<typeof consoleRouter>) {
  const boundary = organizationBoundary.id;
  return router.state.matches.find((match) => match.routeId === boundary)?.status;
}

it.each(["bad.id", `${"x".repeat(65)}/members`])(
  "rejects %s before starting loaders",
  async (path) => {
    const { router, request } = organizationRoute(path);
    await router.load();
    expect(request).not.toHaveBeenCalled();
    expect(organizationStatus(router)).toBe("notFound");
  },
);

it("loads the organization, its members and your roles for the members view", async () => {
  const { router, request } = organizationRoute("acme/members");
  request.mockImplementation(async (req) => success(answerOf(req.url)));
  await router.load();
  expect(router.state.matches.map((match) => match.status)).toEqual([
    "success",
    "success",
    "success",
  ]);
  const sent = await Promise.all(
    request.mock.calls.map(async ([req]) => [req.url.split("/").at(-1), await req.json()]),
  );
  expect(sent.sort()).toEqual([
    ["org.get", { organization: "acme" }],
    ["org_member.list", { organization: "acme", limit: askedRows() }],
    ["principal.me", {}],
  ]);
});

it("reads only the organization for its overview", async () => {
  const { router, request } = organizationRoute("acme");
  request.mockImplementation(async (req) => success(answerOf(req.url)));
  await router.load();
  expect(organizationStatus(router)).toBe("success");
  expect(request).toHaveBeenCalledOnce();
});

it.each([
  ["org.get", "acme", 1],
  ["org_member.list", "acme/members", 3],
  ["principal.me", "acme/members", 3],
] as const)("uses not-found navigation for a refused %s", async (name, path, count) => {
  // An organization the operator holds no role in answers the empty 404.
  const { router, request, expired } = organizationRoute(path);
  request.mockImplementation(async (req) => {
    if (req.url.endsWith(name)) return new Response(null, { status: 404 });
    return success(answerOf(req.url));
  });
  await router.load();
  expect(organizationStatus(router)).toBe("notFound");
  expect(expired).not.toHaveBeenCalled();
  expect(request).toHaveBeenCalledTimes(count);
});

it("pages organization members after the last shown user id", async () => {
  const { queryClient, api, request } = harness();
  const full = Array.from({ length: askedRows() }, (_, n) => ({
    userId: `u${String(n).padStart(2, "0")}`,
    roleName: "member",
  }));
  const last = [{ userId: "zed", roleName: "administrator" }];
  request.mockResolvedValueOnce(success(full)).mockResolvedValueOnce(success(last));
  const options = organizationMembers(api, "acme");
  expect(options.queryKey).not.toEqual(organizationMembers(api, "rival").queryKey);
  const result = await queryClient.fetchInfiniteQuery({ ...options, pages: 3 });
  expect(result.pages).toEqual([{ result: full }, { result: last }]);
  expect(request).toHaveBeenCalledTimes(2);
  expect(await request.mock.calls[1]?.[0].json()).toEqual({
    organization: "acme",
    after: full[listPage - 1]?.userId,
    limit: askedRows(),
  });
  expect(shownPages(result).pages.map(({ result }) => result.length)).toEqual([listPage, 1]);
});
