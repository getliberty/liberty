import { readFileSync } from "node:fs";
import { QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, RouterProvider } from "@tanstack/react-router";
import { renderToString } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { paletteEntries } from "@/app/palette/entries";
import { consoleRouter } from "@/app/router";
import { ChromeContext } from "@/app/shell/chrome";
import { sectionFilter } from "@/app/shell/section-access";
import { organizationSections, projectSections } from "@/app/shell/sections";
import { ThemeContext } from "@/app/theme/context";
import { createThemeStore } from "@/app/theme/preference";
import { readAccess } from "@/features/me/access";
import { me } from "@/features/me/queries";
import { projects } from "@/features/projects/queries";
import type { PrincipalStanding } from "@/generated/types.gen";
import { bare } from "./markup";
import { harness, success } from "./query-harness";

const project = {
  id: "p1",
  displayName: "Blog",
  organizationId: "acme",
  contentMcpPolicy: "drafts",
  createdAt: "2026-12-01T00:00:00Z",
};

// What the server answers in `readRequirements`: the least role per console read.
const viewer = { level: "project", role: "viewer" } as const;
const developer = { level: "project", role: "developer" } as const;
const readRequirements: PrincipalStanding["readRequirements"] = [
  { command: "project.usage", needs: { level: "project", role: "administrator" } },
  { command: "org.get", needs: { level: "organization", role: "member" } },
  { command: "org_member.list", needs: { level: "organization", role: "administrator" } },
  ...[
    "project.get",
    "project.overview",
    "dataset.list",
    "role.list",
    "member.list",
    "invite.list",
  ].map((command) => ({
    command,
    needs: viewer,
  })),
  { command: "access_request.list", needs: viewer },
  ...["cors.list", "token.list", "hook.list"].map((command) => ({ command, needs: developer })),
];
const readerReads = [
  "project.get",
  "project.overview",
  "dataset.list",
  "member.list",
  "invite.list",
];
const allReads = [
  ...readerReads,
  "project.usage",
  "access_request.list",
  "cors.list",
  "token.list",
  "hook.list",
];

/** The standing `principal.me` answers for a person holding `role` on p1 and `member` of acme. */
function standingOf(role: string, reads: string[], instanceAdmin = false): PrincipalStanding {
  return {
    kind: "user",
    id: "u1",
    instanceAdmin,
    organizations: [
      {
        organization: "acme",
        roles: ["member"],
        assignableRoles: ["member"],
        reads: ["org.get"],
        projectReads: [],
        writes: [],
        projectWrites: [],
      },
    ],
    projects: [{ project: "p1", roles: [role], assignableRoles: [], reads, writes: [] }],
    readRequirements,
    writeRequirements: [],
  };
}

const viewerStanding = standingOf("viewer", [...readerReads, "access_request.list"]);
const adminStanding = standingOf("administrator", allReads, true);

const notFound = () =>
  Response.json({}, { status: 404, headers: { "X-Liberty-Session": "active" } });

/** The page at `path` for a person with `standing`; reads not in `allowed` answer 404. */
async function page(path: string, standing: PrincipalStanding, allowed: string[]) {
  const context = harness();
  context.request.mockImplementation(async (request) => {
    const command = request.url.split("/").at(-1) ?? "";
    if (command === "principal.me") return success(standing);
    if (command === "project.list") return success([project]);
    if (command === "project.get") return success(project);
    if (command === "project.overview")
      return allowed.includes(command) ? success({ contentMcpPolicy: "drafts" }) : notFound();
    return allowed.includes(command) ? success([]) : notFound();
  });
  // The sidebar's reads, as a browser has them once it rendered.
  await context.queryClient.fetchQuery(me(context.api));
  await context.queryClient.fetchInfiniteQuery(projects(context.api));
  const router = consoleRouter(
    context,
    createMemoryHistory({ initialEntries: [`${import.meta.env.BASE_URL}${path}`] }),
  );
  await router.load();
  const theme = createThemeStore({
    storage: { getItem: () => null, setItem: vi.fn() },
    media: { matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() },
    root: { dataset: {}, style: { colorScheme: "" } },
  });
  return bare(
    renderToString(
      <ChromeContext value={{ signOut: vi.fn() }}>
        <ThemeContext value={theme}>
          <QueryClientProvider client={context.queryClient}>
            <RouterProvider router={router} />
          </QueryClientProvider>
        </ThemeContext>
      </ChromeContext>,
    ),
  );
}

/** The view, without the sidebar. */
const view = (markup: string) => markup.slice(markup.indexOf("<main>"));

/** A section's closed sidebar entry, with the role it names. */
const closed = (label: string, role: string) =>
  new RegExp(
    `<button type="button" aria-disabled="true" aria-describedby="[^"]+"[^>]*><span>${label}</span><span id="[^"]+">Needs the ${role} role</span></button>`,
  );

describe("the sidebar follows the roles principal.me answers", () => {
  it("shows a project-only member the organization ID without linking to a blocked page", async () => {
    const markup = await page("projects/p1", { ...viewerStanding, organizations: [] }, [
      "project.overview",
    ]);
    expect(markup).toContain("acme");
    expect(markup).not.toContain('href="/organizations/acme"');
    expect(markup).toContain('href="/projects/p1/datasets"');
  });

  it("closes infrastructure to a viewer with the role it needs and hides activity", async () => {
    const markup = await page("projects/p1", viewerStanding, ["project.overview"]);
    expect(markup).toContain('href="/projects/p1/members"');
    expect(markup).not.toContain('href="/projects/p1/cors"');
    expect(markup).toMatch(closed("CORS origins", "developer"));
    expect(markup).toMatch(closed("Usage", "administrator"));
    expect(markup).toMatch(closed("API tokens", "developer"));
    expect(markup).toMatch(closed("Webhooks", "developer"));
    expect(markup).toMatch(closed("Organization members", "organization administrator"));
    expect(markup).not.toContain("Management activity");
  });

  it("closes the same places to an editor, whose reads match a viewer's", async () => {
    const editor = standingOf("editor", viewerStanding.projects[0]?.reads ?? []);
    const markup = await page("projects/p1", editor, ["project.overview"]);
    expect(markup).toContain('href="/projects/p1/invitations"');
    expect(markup).toMatch(closed("CORS origins", "developer"));
  });

  it("opens every section to an administrator, and activity to an instance administrator", async () => {
    const markup = await page("projects/p1", adminStanding, ["project.overview"]);
    for (const section of projectSections) {
      expect(markup).not.toContain(`<span>${section.label}</span><span id=`);
    }
    expect(markup).toContain('href="/projects/p1/cors"');
    expect(markup).toContain('href="/projects/p1/webhooks"');
    expect(markup).toContain('href="/activity"');
  });
});

describe("a section the server hides", () => {
  it("names the role that opens it", async () => {
    const markup = view(await page("projects/p1/cors", viewerStanding, []));
    expect(markup).toContain("<h1");
    expect(markup).toContain("Needs the developer role");
    expect(markup).toContain(
      "Your roles here do not open CORS origins. A project administrator can give you the developer role.",
    );
    expect(markup).not.toContain("Page unavailable");
  });

  it("stays generic when your roles open it, so a refusal tells nothing new", async () => {
    const markup = view(await page("projects/p1/members", viewerStanding, []));
    expect(markup).toContain("Page unavailable");
    expect(markup).not.toContain("Needs the");
  });
});

describe("read access", () => {
  const organizationAdmin: PrincipalStanding = {
    ...standingOf("viewer", []),
    organizations: [
      {
        organization: "acme",
        roles: ["administrator"],
        assignableRoles: [],
        reads: ["org.get", "org_member.list"],
        projectReads: ["project.get", "member.list"],
        writes: ["org.update", "org.delete", "project.create"],
        projectWrites: ["member.set_role"],
      },
    ],
    projects: [],
  };

  it("counts organization roles on a project without a direct membership", () => {
    const target = { project: "p2", organization: "acme" };
    expect(readAccess(organizationAdmin, target, "member.list")).toEqual({ kind: "allowed" });
    expect(readAccess(organizationAdmin, target, "dataset.list")).toEqual({
      kind: "needs-role",
      role: viewer,
    });
    // Until the project's organization is known, the console cannot tell.
    const unplaced = { project: "p2", organization: undefined };
    expect(readAccess(organizationAdmin, unplaced, "member.list")).toEqual({ kind: "unknown" });
  });

  it("leaves the decision to the server until principal.me answers or for a read it omits", () => {
    expect(readAccess(undefined, { organization: "acme" }, "org.get")).toEqual({ kind: "unknown" });
    expect(readAccess(organizationAdmin, { organization: "acme" }, "audit.list")).toEqual({
      kind: "unknown",
    });
  });

  it("hides a read no role opens", () => {
    const instanceOnly = {
      ...organizationAdmin,
      readRequirements: [{ command: "audit.list", needs: null }],
    };
    expect(readAccess(instanceOnly, { organization: "acme" }, "audit.list")).toEqual({
      kind: "never",
    });
  });

  it("names a command of the console API for every section", () => {
    const paths = Object.keys(
      JSON.parse(readFileSync(new URL("../codegen/openapi.json", import.meta.url), "utf8")).paths,
    );
    for (const { read } of [...projectSections, ...organizationSections]) {
      expect(paths).toContain(`/console/api/v1/commands/${read}`);
    }
  });
});

describe("the command palette", () => {
  const sources = {
    project: { id: "p1", name: "Blog" },
    organization: { id: "acme", name: "Acme" },
    projects: [],
    organizations: [],
    datasets: [],
    theme: { preference: "dark", theme: "dark" },
  } as const;
  const actions = { chooseTheme: vi.fn(), signOut: vi.fn() };
  const labels = (standing: PrincipalStanding | undefined, isError = false) => {
    const include = sectionFilter(
      { data: standing && { result: standing }, isError },
      { projectId: "p1", organization: "acme" },
    );
    return paletteEntries(sources, actions, include).map((entry) => entry.label);
  };

  it("offers only sections the caller can open", () => {
    expect(labels(viewerStanding)).not.toContain("Management activity");
    expect(labels(viewerStanding)).not.toContain("CORS origins");
    expect(labels(adminStanding)).toContain("CORS origins");
    expect(labels(adminStanding)).toContain("Management activity");
    expect(labels(adminStanding)).toContain("Usage");
    expect(labels(viewerStanding)).not.toContain("Usage");
    expect(labels(undefined, true)).not.toContain("Management activity");
    expect(labels(adminStanding, true)).not.toContain("Management activity");
  });
});
