// @vitest-environment happy-dom
import { QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, RouterProvider } from "@tanstack/react-router";
import { renderToString } from "react-dom/server";
import { expect, it, vi } from "vitest";
import { consoleRouter } from "@/app/router";
import { ChromeContext } from "@/app/shell/chrome";
import { directorySections, projectSections } from "@/app/shell/sections";
import { ThemeContext } from "@/app/theme/context";
import { createThemeStore } from "@/app/theme/preference";
import { click, openConsole, settle, setViewportWidth, typeInto } from "./console-dom";
import { harness, projectStanding, success } from "./query-harness";

const project = {
  id: "p1",
  displayName: "Blog",
  organizationId: "acme",
  contentMcpPolicy: "drafts",
  createdAt: "2026-12-01T00:00:00Z",
};

// A project editor who is no member of the project's organization: the server hides it.
function answer(request: Request) {
  if (request.url.endsWith("org.get")) {
    return Response.json(
      { error: "not found" },
      { status: 404, headers: { "X-Liberty-Session": "active" } },
    );
  }
  if (request.url.endsWith("principal.me")) {
    return success({
      id: "editor",
      kind: "user",
      instanceAdmin: false,
      organizations: [],
      projects: [],
      readRequirements: [],
      writeRequirements: [],
    });
  }
  if (request.url.endsWith("project.list")) return success([project]);
  return success([]);
}

it("keeps the page when preloading an organization you cannot read fails", async () => {
  const context = harness();
  context.request.mockImplementation(async (request) => answer(request));
  const router = consoleRouter(
    context,
    createMemoryHistory({ initialEntries: [import.meta.env.BASE_URL] }),
  );
  await router.load();
  // Hovering the sidebar's organization link preloads its route; the read answers 404.
  await router.preloadRoute({ to: "/organizations/$orgId", params: { orgId: "acme" } });

  const theme = createThemeStore({
    storage: { getItem: () => null, setItem: vi.fn() },
    media: { matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() },
    root: { dataset: {}, style: { colorScheme: "" } },
  });
  const page = renderToString(
    <ChromeContext value={{ signOut: vi.fn() }}>
      <ThemeContext value={theme}>
        <QueryClientProvider client={context.queryClient}>
          <RouterProvider router={router} />
        </QueryClientProvider>
      </ThemeContext>
    </ChromeContext>,
  );
  expect(page).not.toContain("Page unavailable");
  expect(page).toContain("Blog");
});

it("opens a project on its overview, with its datasets next", () => {
  expect(projectSections.map((section) => section.label)).toEqual([
    "Overview",
    "Datasets",
    "GROQ",
    "Usage",
    "Members",
    "Invitations",
    "Access requests",
    "CORS origins",
    "API tokens",
    "Webhooks",
    "MCP settings",
  ]);
  expect(projectSections[0]?.to).toBe("/projects/$projectId");
});

it("renders sidebar directory entries from directorySections with exact matching and no activity preload", async () => {
  const adminStanding = (request: Request) => {
    if (request.url.endsWith("principal.me")) {
      return success({
        id: "admin",
        kind: "user",
        instanceAdmin: true,
        organizations: [],
        projects: [],
        readRequirements: [],
        writeRequirements: [],
      });
    }
    if (request.url.endsWith("project.get")) return success(project);
    if (request.url.endsWith("org.get")) return success({ id: "acme", name: "Acme", slug: null });
    return answer(request);
  };

  const commands: string[] = [];
  const track = async (request: Request) => {
    commands.push(request.url.split("/").at(-1) ?? "");
    return adminStanding(request);
  };

  const { router } = await openConsole("projects?filter=blog", track);
  const directoryLinks = () =>
    [...document.querySelectorAll("aside nav > div:first-child a")].map((link) => ({
      label: link.textContent,
      href: link.getAttribute("href"),
      current: link.getAttribute("aria-current"),
    }));

  await settle(() => expect(directoryLinks()).toHaveLength(directorySections.length));
  expect(directoryLinks().map(({ label, href }) => ({ label, href }))).toEqual(
    directorySections.map(({ label, to }) => ({ label, href: to })),
  );
  expect(directoryLinks().filter((link) => link.current === "page")).toEqual([
    { label: "Projects", href: "/projects", current: "page" },
  ]);

  // Activity link sets preload={false}: hovering or focusing it must not call audit.list.
  const activityLink = document.querySelector('aside nav a[href="/activity"]');
  activityLink?.dispatchEvent(new MouseEvent("mouseenter", { bubbles: true }));
  activityLink?.dispatchEvent(new FocusEvent("focus", { bubbles: true }));
  await new Promise((resolve) => setTimeout(resolve, 100));
  expect(commands).not.toContain("audit.list");

  // Exact matching keeps Projects and Organizations inactive on nested child routes.
  await router.navigate({ to: "/projects/$projectId", params: { projectId: "p1" } });
  await settle(() => expect(directoryLinks().some((link) => link.current === "page")).toBe(false));
  await router.navigate({ to: "/organizations/$orgId", params: { orgId: "acme" } });
  await settle(() => expect(directoryLinks().some((link) => link.current === "page")).toBe(false));
});

it("hides users and management activity from non-instance-admins", async () => {
  await openConsole("projects", async (request) => answer(request));
  const expected = directorySections.filter((section) => !section.instanceOnly);
  const links = [...document.querySelectorAll("aside nav > div:first-child a")];
  expect(
    links.map((link) => ({ label: link.textContent, href: link.getAttribute("href") })),
  ).toEqual(expected.map(({ label, to }) => ({ label, href: to })));
});

it("marks the current page in mobile navigation and closes without changing routes", async () => {
  setViewportWidth(375);
  const { router } = await openConsole("", async (request) => answer(request));
  const path = router.state.location.pathname;
  const trigger = document.querySelector('[aria-label="Open navigation"]');
  await click(trigger);
  const sheet = document.querySelector('[role="dialog"][aria-label="Navigation"]');
  expect(trigger?.getAttribute("aria-expanded")).toBe("true");
  expect(sheet?.querySelector('nav [aria-current="page"]')?.textContent).toBe("Home");
  await click(sheet?.querySelector('[aria-label="Close navigation"]'));
  await settle(() => expect(sheet?.isConnected).toBe(false));
  expect(trigger?.getAttribute("aria-expanded")).toBe("false");
  expect(router.state.location.pathname).toBe(path);
});

it("keeps the active sidebar section when a detail is selected", async () => {
  await openConsole("projects/p1/members?selected=u1", async (request) =>
    request.url.endsWith("project.get") ? success(project) : answer(request),
  );
  const current = document.querySelectorAll('aside nav [aria-current="page"]');
  expect([...current].map((link) => link.textContent)).toEqual(["Members"]);
});

it("can collapse and reopen the rail while keeping the page mounted", async () => {
  await openConsole("", async (request) => answer(request));
  const toggle = document.querySelector('[aria-label="Toggle sidebar"]');
  const page = document.querySelector("main");
  await click(toggle);
  expect(toggle?.getAttribute("aria-expanded")).toBe("false");
  expect(document.querySelector("aside")?.hidden).toBe(false);
  expect(document.querySelector("aside nav a[aria-current=page] svg")).toBeTruthy();
  expect(document.querySelector("aside")?.dataset.compact).toBe("true");
  await click(toggle);
  expect(toggle?.getAttribute("aria-expanded")).toBe("true");
  expect(document.querySelector("aside")?.hidden).toBe(false);
  expect(document.querySelector("main")).toBe(page);
});

it("resolves organization names for all projects with one shared list, without hover or per-row reads", async () => {
  const commands: string[] = [];
  await openConsole("projects", async (request) => {
    const command = request.url.split("/").at(-1) ?? "";
    commands.push(command);
    if (command === "project.list")
      return success([
        project,
        { ...project, id: "p2", displayName: "Shop" },
        { ...project, id: "p3", organizationId: "unlisted" },
      ]);
    if (command === "principal.me")
      return success({
        ...projectStanding(["project.get"]),
        organizations: [
          {
            organization: "acme",
            roles: ["member"],
            assignableRoles: [],
            reads: ["org.get"],
            projectReads: [],
            writes: [],
            projectWrites: [],
          },
        ],
      });
    if (command === "org.list") return success([{ id: "acme", name: "Acme Studio", slug: null }]);
    return answer(request);
  });
  await settle(() => expect(document.querySelector("aside")?.textContent).toContain("Acme Studio"));
  expect(document.querySelectorAll('main a[href$="/organizations/acme"]')).toHaveLength(2);
  expect(document.querySelector('main a[href$="/organizations/acme"]')?.textContent).toBe(
    "Acme Studio",
  );
  expect(document.querySelector("aside")?.textContent).toContain("unlisted");
  expect(document.querySelector('main a[href$="/organizations/unlisted"]')).toBeNull();
  const filter = document.querySelector<HTMLInputElement>("main input[type=search]");
  if (!filter) throw new Error("Missing directory filter");
  await typeInto(filter, "Studio");
  expect(document.querySelectorAll("main tbody tr")).toHaveLength(2);
  expect(commands.filter((c) => c === "org.list")).toHaveLength(1);
  expect(commands).not.toContain("org.get");
});

it("opens the account menu on demand and keeps sign-out available", async () => {
  const { signOut } = await openConsole("projects", async (request) => answer(request));
  const account = () => document.querySelector('[aria-label="Account editor"]');
  await settle(() => expect(account()).toBeTruthy());
  await click(account());
  const logout = () =>
    [...document.querySelectorAll("button")].find(
      (button) => button.textContent?.trim() === "Sign out",
    );
  await settle(() => expect(logout()).toBeTruthy());
  expect(document.body.textContent).toContain("Console server");
  expect(document.body.textContent).toContain(import.meta.env.VITE_CONSOLE_VERSION);
  expect(signOut).not.toHaveBeenCalled();
  await click(logout());
  expect(signOut).toHaveBeenCalledOnce();
});
