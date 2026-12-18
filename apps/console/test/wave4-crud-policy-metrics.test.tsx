// @vitest-environment happy-dom

import { QueryClientProvider } from "@tanstack/react-query";
import { describe, expect, it } from "vitest";
import { RuntimeMetricsPanel } from "@/features/metrics/metrics-panel";
import { CreateOrganizationForm, EditOrganizationCard } from "@/features/organizations/crud";
import { ContentMcpPolicyCard } from "@/features/projects/content-policy";
import { CreateProjectForm, EditProjectCard } from "@/features/projects/crud";
import type { InstanceRuntimeMetricsSnapshot, PrincipalStanding } from "@/generated/types.gen";
import { choose, click, mount, openConsole, settle, typeInto } from "./console-dom";
import { harness, planned, refused, success } from "./query-harness";
import { planOf } from "./write-harness";

async function fill(labelText: string, value: string) {
  const label = [...document.querySelectorAll("label")].find(
    (el) => el.textContent?.trim() === labelText,
  );
  const id = label?.getAttribute("for");
  const input = id ? document.getElementById(id) : null;
  if (!(input instanceof HTMLInputElement)) throw new Error(`Missing input for ${labelText}`);
  await typeInto(input, value);
}

async function submit() {
  await click(document.querySelector("button[type=submit]"));
}

const metricsSnapshot: InstanceRuntimeMetricsSnapshot = {
  process: {
    uptimeSeconds: 93780,
    rssBytes: 256 * 1024 * 1024,
    virtualBytes: 1024 * 1024 * 1024,
    cpuPercent: 14.2,
  },
  host: {
    swapTotalBytes: null,
    swapUsedBytes: null,
    pressure: null,
    compressedBytes: null,
    stallPercent: null,
    memoryUsedBytes: 10 * 1024 * 1024 * 1024,
    memoryTotalBytes: 16 * 1024 * 1024 * 1024,
    cpuCount: 8,
    cpuUsagePercent: 32.5,
    loadAvg1m: 1.4,
    loadAvg5m: 1.2,
    loadAvg15m: 0.95,
  },
  pools: {
    primary: { used: 4, idle: 6, max: 20, pending: 0 },
    commit: { used: 1, idle: 3, max: 8, pending: 0 },
  },
  realtime: {
    activeListeners: 12,
    maxListeners: 1000,
    activePresenceSockets: 5,
    activePresenceRooms: 2,
    requestsInUse: 3,
    requestsMax: 256,
    querySlotsInUse: 2,
    querySlotsMax: 16,
  },
  queryCache: {
    entries: 48,
    weightBytes: 4 * 1024 * 1024,
    maxWeightBytes: 64 * 1024 * 1024,
    hits: 920,
    misses: 80,
    evictions: 2,
  },
  queues: {
    pendingTxns: 3,
    unflushedSequencerBatches: 1,
    webhookPending: 2,
    webhookFailed: 0,
    capped: false,
  },
};

function standing(instanceAdmin: boolean): PrincipalStanding {
  return {
    kind: "user",
    id: instanceAdmin ? "admin" : "viewer",
    instanceAdmin,
    organizations: [
      {
        organization: "acme",
        roles: [instanceAdmin ? "administrator" : "member"],
        assignableRoles: [instanceAdmin ? "administrator" : "member"],
        reads: ["org.get"],
        projectReads: [],
        writes: instanceAdmin ? ["org.update", "org.delete", "project.create"] : [],
        projectWrites: [],
      },
    ],
    projects: [
      {
        project: "p1",
        roles: [instanceAdmin ? "administrator" : "viewer"],
        assignableRoles: [],
        reads: ["project.get", "project.overview"],
        writes: instanceAdmin
          ? ["project.update", "project.content_policy.set", "project.delete"]
          : [],
      },
    ],
    readRequirements: [
      { command: "org.get", needs: { level: "organization", role: "member" } },
      { command: "project.get", needs: { level: "project", role: "viewer" } },
      { command: "project.overview", needs: { level: "project", role: "viewer" } },
    ],
    writeRequirements: [
      { command: "org.update", needs: { level: "organization", role: "administrator" } },
      { command: "org.delete", needs: { level: "organization", role: "administrator" } },
      { command: "project.create", needs: { level: "organization", role: "administrator" } },
      { command: "project.update", needs: { level: "project", role: "developer" } },
      { command: "project.content_policy.set", needs: { level: "project", role: "developer" } },
      { command: "project.delete", needs: { level: "project", role: "administrator" } },
    ],
  };
}

describe("Content MCP policy control", () => {
  it("loads MCP settings from the project without loading the overview", async () => {
    const { request } = await openConsole("projects/p1/mcp", async (req) => {
      if (req.url.endsWith("principal.me")) return success(standing(false));
      if (req.url.endsWith("project.get"))
        return success({
          id: "p1",
          organizationId: "acme",
          displayName: "Site",
          contentMcpPolicy: "read",
        });
      return success([]);
    });
    await settle(() => {
      expect(document.querySelector("main")?.textContent).toContain("Read only");
      expect(document.querySelector("main form")).toBeNull();
    });
    expect(request.mock.calls.some(([req]) => req.url.endsWith("project.overview"))).toBe(false);
  });

  it("keeps MCP settings read-only when principal.me fails", async () => {
    await openConsole("projects/p1/mcp", async (req) => {
      if (req.url.endsWith("principal.me")) return refused({}, 503);
      if (req.url.endsWith("project.get"))
        return success({
          id: "p1",
          organizationId: "acme",
          displayName: "Site",
          contentMcpPolicy: "drafts",
        });
      return success([]);
    });
    await settle(() => {
      expect(document.querySelector("main")?.textContent).toContain("Current policy");
      expect(document.querySelector("main input[type=radio]")).toBeNull();
    });
  });

  it("renders read-only view when caller cannot edit policy", async () => {
    const { queryClient, api } = harness();
    await mount(
      <QueryClientProvider client={queryClient}>
        <ContentMcpPolicyCard
          api={api}
          queryClient={queryClient}
          project="p1"
          policy="drafts"
          canEdit={false}
        />
      </QueryClientProvider>,
    );
    expect(document.body.textContent).toContain("Drafts & releases");
    expect(document.querySelectorAll("input[type=radio]")).toHaveLength(0);
  });

  it("updates policy via project.content_policy.set when caller has permission", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(
      success({
        id: "p1",
        organizationId: "acme",
        displayName: "Site",
        contentMcpPolicy: "publish",
      }),
    );
    await mount(
      <QueryClientProvider client={queryClient}>
        <ContentMcpPolicyCard
          api={api}
          queryClient={queryClient}
          project="p1"
          policy="drafts"
          canEdit={true}
        />
      </QueryClientProvider>,
    );
    const publishRadio = document.querySelector("input[type=radio][value=publish]");
    await click(publishRadio);
    await submit();
    await settle(() =>
      expect(document.body.textContent).toContain("Content MCP policy updated to Full publishing"),
    );
    const body = await request.mock.calls[0]?.[0].json();
    expect(body).toEqual({ input: { project: "p1", policy: "publish" }, dryRun: false });
  });
});

describe("Organization and Project CRUD forms", () => {
  it("validates and creates an organization with review-then-apply", async () => {
    const { queryClient, api, request } = harness();
    request
      .mockResolvedValueOnce(planned(planOf("org.create", "instance", { hasSlug: true })))
      .mockResolvedValueOnce(
        success({
          id: "o12345678",
          name: "Acme News",
          slug: "acme-news",
          createdAt: "2026-12-19T12:00:00Z",
          creator: { userId: "admin", roleName: "administrator" },
        }),
      );
    await mount(
      <QueryClientProvider client={queryClient}>
        <CreateOrganizationForm api={api} queryClient={queryClient} />
      </QueryClientProvider>,
    );
    await fill("Name", "Acme News");
    await fill("Slug (optional)", "BAD SLUG!");
    await submit();
    expect(document.body.textContent).toContain("lowercase letters");
    expect(request).not.toHaveBeenCalled();

    await fill("Slug (optional)", "acme-news");
    await submit();
    await settle(() => expect(document.body.textContent).toContain("Create organization"));
    await submit();
    await settle(() =>
      expect(document.body.textContent).toContain("Created organization Acme News (o12345678)."),
    );
  });

  it("shows server refusal inline when updating organization slug conflicts", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(
      refused({ code: "conflict", message: "Organization slug already exists." }, 409),
    );
    await mount(
      <QueryClientProvider client={queryClient}>
        <EditOrganizationCard
          api={api}
          queryClient={queryClient}
          organization={{ id: "acme", name: "Acme", slug: "acme" }}
        />
      </QueryClientProvider>,
    );
    await fill("Slug (optional)", "taken-slug");
    await submit();
    await settle(() =>
      expect(document.querySelector("[role=alert]")?.textContent).toContain(
        "Organization slug already exists.",
      ),
    );
  });

  it("creates a project through the review flow", async () => {
    const { queryClient, api, request } = harness();
    request
      .mockResolvedValueOnce(planned(planOf("project.create", "acme", { organizationId: "acme" })))
      .mockResolvedValueOnce(
        success({
          id: "p99",
          organizationId: "acme",
          displayName: "Docs",
          contentMcpPolicy: "drafts",
          createdAt: "2026-12-19T12:00:00Z",
          creator: { userId: "admin", roleName: "administrator" },
        }),
      );
    await mount(
      <QueryClientProvider client={queryClient}>
        <CreateProjectForm
          api={api}
          queryClient={queryClient}
          organizations={["acme"]}
          fixedOrganization="acme"
        />
      </QueryClientProvider>,
    );
    await fill("Display name", "Docs");
    await submit();
    await settle(() => expect(document.body.textContent).toContain("Create project"));
    await submit();
    await settle(() => expect(document.body.textContent).toContain("Created project Docs (p99)."));
  });

  it("renames a project through the review flow", async () => {
    const { queryClient, api, request } = harness();
    request
      .mockResolvedValueOnce(planned(planOf("project.update", "p99", { displayNameChanged: true })))
      .mockResolvedValueOnce(
        success({
          id: "p99",
          organizationId: "acme",
          displayName: "Docs v2",
          contentMcpPolicy: "drafts",
        }),
      );
    await mount(
      <QueryClientProvider client={queryClient}>
        <EditProjectCard
          api={api}
          queryClient={queryClient}
          project={{
            id: "p99",
            organizationId: "acme",
            displayName: "Docs",
            contentMcpPolicy: "drafts",
          }}
        />
      </QueryClientProvider>,
    );
    await fill("Display name", "Docs v2");
    await submit();
    await settle(() => expect(document.body.textContent).toContain("Save name"));
    await submit();
    await settle(() => expect(document.body.textContent).toContain("Saved project name."));
  });
});

describe("Runtime metrics dashboard", () => {
  it("renders full telemetry for instance admins with pause/resume and standalone fallback", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(success(metricsSnapshot));
    await mount(
      <QueryClientProvider client={queryClient}>
        <RuntimeMetricsPanel api={api} />
      </QueryClientProvider>,
    );
    await settle(() => expect(document.body.textContent).toContain("256.0 MiB"));
    expect(document.body.textContent).toContain("4/20 used");
    expect(document.body.textContent).toContain("92% hit");
    expect(document.body.textContent).toContain("5 in 2");
    expect(document.body.textContent).toContain("Live · 5s");

    const pauseBtn = [...document.querySelectorAll("button")].find(
      (b) => b.textContent?.trim() === "Pause",
    );
    await click(pauseBtn);
    expect(document.body.textContent).toContain("Paused");
    expect(document.querySelector("polyline")).toBeNull();

    request.mockResolvedValueOnce(
      success({
        ...metricsSnapshot,
        host: {
          ...metricsSnapshot.host,
          cpuUsagePercent: 45,
          memoryUsedBytes: Math.floor(metricsSnapshot.host.memoryTotalBytes * 0.95),
        },
        queues: { ...metricsSnapshot.queues, capped: true },
      }),
    );
    await click(document.querySelector('button[aria-label="Refresh runtime telemetry"]'));
    await settle(() => expect(document.body.textContent).toContain("Queue scan limit reached"));
    expect(document.body.textContent).toContain("Paused");
    expect(
      document.querySelector('svg[aria-label^="Host CPU"]')?.getAttribute("aria-label"),
    ).toContain("2 samples · peak 45.0%");

    const memory = [...document.querySelectorAll("button")].find((b) =>
      b.textContent?.includes("Host memory"),
    );
    await click(memory);
    expect(memory?.classList.contains("text-brand")).toBe(true);
    expect(document.body.textContent).toContain("wired and compressed memory");
    expect(memory?.textContent).toContain("Pressure unavailable");
    expect(document.querySelector('[aria-label="Memory breakdown"]')?.textContent).toContain(
      "Swap usedUnavailable",
    );
    expect(document.querySelector('input[type="range"]')?.getAttribute("aria-label")).toBe(
      "Inspect Host memory samples",
    );
    expect(
      document.querySelector('svg[aria-label^="Host memory"]')?.getAttribute("aria-label"),
    ).toContain("2 samples");
    await click(memory);
    expect(document.querySelector("polyline")).toBeNull();
    expect(request).toHaveBeenCalledTimes(2);
    request.mockResolvedValueOnce(refused({}, 503));
    await click(pauseBtn);
    await settle(() => expect(document.body.textContent).toContain("Stale"));
    expect(document.body.textContent).toContain("Last updated");
    expect(document.body.textContent).toContain("45.0%");
  });

  it.each([
    { pressure: "normal", stallPercent: null, signal: "Normal pressure", className: "text-brand" },
    {
      pressure: "warning",
      stallPercent: null,
      signal: "Pressure warning",
      className: "text-warning",
    },
    {
      pressure: "critical",
      stallPercent: null,
      signal: "Critical pressure",
      className: "text-destructive",
    },
    { pressure: null, stallPercent: 0.02, signal: "Stalled 0.02%", className: "text-brand" },
  ] as const)(
    "shows native memory diagnostics for $signal without classifying RAM usage",
    async ({ pressure, stallPercent, signal, className }) => {
      const { queryClient, api, request } = harness();
      const host = {
        ...metricsSnapshot.host,
        pressure,
        stallPercent,
        compressedBytes: pressure ? 512 * 1024 * 1024 : null,
        swapUsedBytes: 0,
        swapTotalBytes: pressure ? null : 1024 * 1024 * 1024,
      };
      request.mockResolvedValueOnce(success({ ...metricsSnapshot, host }));
      await mount(
        <QueryClientProvider client={queryClient}>
          <RuntimeMetricsPanel api={api} />
        </QueryClientProvider>,
      );
      await settle(() => expect(document.body.textContent).toContain(signal));
      const memory = [...document.querySelectorAll("button")].find((b) =>
        b.textContent?.includes(signal),
      );
      expect(memory?.classList.contains(className)).toBe(true);
      expect(document.querySelector('[aria-label="Memory breakdown"]')).toBeNull();
      await click(memory);
      const breakdown = document.querySelector('[aria-label="Memory breakdown"]');
      const value = (label: string) =>
        Array.from(breakdown?.querySelectorAll("dt") ?? []).find((dt) => dt.textContent === label)
          ?.nextElementSibling?.textContent;
      expect(value("RAM used")).toBe("10.0 GiB / 16.0 GiB");
      expect(value("Liberty Console RSS")).toBe("256.0 MiB");
      expect(value("Compressed data")).toBe(pressure ? "512.0 MiB" : "Unavailable");
      expect(value("Swap used")).toBe(pressure ? "0 B" : "0 B / 1.0 GiB");
      if (stallPercent != null) expect(breakdown?.textContent).toContain("10 seconds");
    },
  );

  it("explains standalone console mode when realtime and queryCache are null", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(
      success({ ...metricsSnapshot, realtime: null, queryCache: null }),
    );
    await mount(
      <QueryClientProvider client={queryClient}>
        <RuntimeMetricsPanel api={api} />
      </QueryClientProvider>,
    );
    await settle(() => expect(document.body.textContent).toContain("standalone process"));
  });

  it("reads only the active authorized project and removes its activity on switching", async () => {
    const reads: string[] = [];
    const visible = ["p1", "p2"].map((id) => ({
      id,
      organizationId: "acme",
      displayName: id,
      contentMcpPolicy: "drafts",
    }));
    await openConsole("", async (request) => {
      if (request.url.endsWith("principal.me")) return success(standing(false));
      if (request.url.endsWith("project.list")) return success(visible);
      if (request.url.endsWith("project.overview")) {
        reads.push((await request.json()).project);
        return success({
          contentMcpPolicy: "drafts",
          datasets: [
            {
              name: "production",
              headSeq: null,
              lastCommitAt: null,
              oldestUnsequencedAt: "2026-12-20T13:40:00Z",
              documents: { value: 4, capped: false },
              unsequenced: { value: 1, capped: false },
            },
          ],
          members: { direct: 2, pendingInvitations: 1, pendingAccessRequests: 3 },
        });
      }
      return success([]);
    });
    const main = document.querySelector("main");
    const requests = () => main?.querySelector('a[href$="/p1/access-requests"]');
    await settle(() => expect(requests()?.textContent).toContain("3"));
    expect(main?.textContent).toContain("1 commit awaiting sequencing");
    expect(main?.textContent).not.toContain("Failed webhooks");
    await choose(main?.querySelector("select"), "p2");
    expect(requests()).toBeNull();
    expect(reads).toEqual(["p1"]);
  });

  it("hides runtime metrics and never requests instance.metrics for non-admin users", async () => {
    const seen: string[] = [];
    await openConsole("", async (request) => {
      seen.push(request.url);
      if (request.url.endsWith("principal.me")) return success(standing(false));
      if (request.url.endsWith("project.list")) return success([]);
      return success([]);
    });
    await settle(() => expect(document.body.textContent).toContain("Projects"));
    expect(seen.some((url) => url.endsWith("instance.metrics"))).toBe(false);
    expect(document.body.textContent).not.toContain("Runtime telemetry");
  });

  it("keeps project creation on Home without polling operator metrics", async () => {
    const { request } = await openConsole("", async (request) => {
      if (request.url.endsWith("principal.me")) return success(standing(true));
      if (request.url.endsWith("project.list")) return success([]);
      return success([]);
    });
    await settle(() => expect(document.body.textContent).toContain("New project"));
    expect(request.mock.calls.some(([req]) => req.url.endsWith("instance.metrics"))).toBe(false);
  });

  it("shows runtime metrics on the instance administrator route", async () => {
    await openConsole("runtime", async (request) => {
      if (request.url.endsWith("principal.me")) return success(standing(true));
      if (request.url.endsWith("instance.metrics")) return success(metricsSnapshot);
      return success([]);
    });
    await settle(() => {
      expect(document.body.textContent).toContain("Runtime telemetry");
      expect(document.body.textContent).toContain("256.0 MiB");
    });
  });

  it("still loads active project activity when principal.me fails", async () => {
    await openConsole("", async (request) => {
      if (request.url.endsWith("principal.me")) return refused({}, 503);
      if (request.url.endsWith("project.list"))
        return success([
          { id: "p1", organizationId: "acme", displayName: "Site", contentMcpPolicy: "drafts" },
        ]);
      if (request.url.endsWith("project.overview"))
        return success({
          contentMcpPolicy: "drafts",
          members: { direct: 1, pendingInvitations: 0, pendingAccessRequests: 2 },
        });
      return success([]);
    });
    await settle(() =>
      expect(document.querySelector('main a[href$="/p1/access-requests"]')?.textContent).toContain(
        "2",
      ),
    );
  });
});
