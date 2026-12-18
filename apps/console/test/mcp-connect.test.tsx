// @vitest-environment happy-dom

import { QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { describe, expect, it, vi } from "vitest";
import { filterMcpEvents, McpActivityCard } from "@/features/projects/mcp-activity";
import { buildMcpSnippet, McpConnectCard } from "@/features/projects/mcp-connect";
import type { AuditAuditSummary } from "@/generated/types.gen";
import { click, mount, openConsole, settle } from "./console-dom";
import { harness, success } from "./query-harness";

function buttonByText(label: string): HTMLButtonElement | undefined {
  return [...document.querySelectorAll("button")].find(
    (button) => button.textContent?.trim() === label,
  );
}

describe("McpConnectCard", () => {
  it("switches between Claude Code, Cursor, Windsurf and Remote OAuth vs Local stdio with policy ceiling", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    await mount(
      <McpConnectCard project="blog-prod" policy="drafts" mcpOrigin="https://lake.example.com" />,
    );

    expect(document.body.textContent).toContain("Drafts & releases");
    expect(document.querySelector("pre")?.textContent).toContain(
      "claude mcp add --transport http 'liberty-blog-prod' 'https://lake.example.com/mcp'",
    );

    await click(buttonByText("Cursor"));
    const cursorRemote = document.querySelector("pre")?.textContent ?? "";
    expect(JSON.parse(cursorRemote)).toEqual({
      mcpServers: {
        "liberty-blog-prod": { url: "https://lake.example.com/mcp" },
      },
    });

    await click(buttonByText("Windsurf"));
    const windsurfRemote = document.querySelector("pre")?.textContent ?? "";
    expect(JSON.parse(windsurfRemote)).toEqual({
      mcpServers: {
        "liberty-blog-prod": { serverUrl: "https://lake.example.com/mcp" },
      },
    });

    await click(buttonByText("Local stdio"));
    const windsurfStdio = document.querySelector("pre")?.textContent ?? "";
    expect(JSON.parse(windsurfStdio)).toMatchObject({
      mcpServers: {
        "liberty-blog-prod": {
          command: "liberty",
          args: ["mcp", "--stdio", "--content-project", "blog-prod"],
        },
      },
    });

    await click(buttonByText("Claude Code"));
    expect(document.querySelector("pre")?.textContent).toContain(
      "liberty mcp --stdio --content-project 'blog-prod'",
    );

    await click(buttonByText("Copy snippet"));
    await settle(() => expect(buttonByText("Copied")).toBeTruthy());
    expect(writeText).toHaveBeenCalledWith(
      buildMcpSnippet({
        client: "claude-code",
        transport: "stdio",
        project: "blog-prod",
        origin: "https://lake.example.com",
      }).code,
    );
  });

  it("clears copy feedback on snippet changes and reports missing clipboard access", async () => {
    const pending = Promise.withResolvers<void>();
    const writeText = vi.fn().mockReturnValueOnce(pending.promise).mockResolvedValue(undefined);
    vi.stubGlobal(
      "navigator",
      Object.create(navigator, { clipboard: { value: { writeText }, configurable: true } }),
    );
    try {
      await mount(
        <McpConnectCard project="docs" policy="read" mcpOrigin="https://api.example.com" />,
      );
      await click(buttonByText("Copy snippet"));
      await click(buttonByText("Cursor"));
      await act(async () => pending.resolve());
      expect(buttonByText("Copied")).toBeUndefined();
      await click(buttonByText("Copy snippet"));
      await settle(() => expect(buttonByText("Copied")).toBeTruthy());
      await click(buttonByText("Windsurf"));
      expect(buttonByText("Copy snippet")).toBeTruthy();
      Object.defineProperty(navigator, "clipboard", { value: undefined });
      await click(buttonByText("Copy snippet"));
      await settle(() => expect(buttonByText("Copy failed")).toBeTruthy());
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("displays the active policy badge for read and publish ceilings", async () => {
    await mount(
      <McpConnectCard project="docs" policy="read" mcpOrigin="https://api.example.com" />,
    );
    expect(document.body.textContent).toContain("Read only");
    expect(document.body.textContent).toContain("Read only (read)");

    await mount(
      <McpConnectCard project="docs" policy="publish" mcpOrigin="https://api.example.com" />,
    );
    expect(document.body.textContent).toContain("Full publishing");
    expect(document.body.textContent).toContain("Full publishing (publish)");
  });

  it("defaults Remote OAuth to explicit Content MCP placeholder and rejects invalid or non-HTTP origins", async () => {
    await mount(<McpConnectCard project="docs" policy="read" />);
    const pre = document.querySelector("pre")?.textContent ?? "";
    expect(pre).toContain("https://content.mcp.example.com/mcp");
    expect(document.body.textContent).toContain("Replace");
    expect(document.body.textContent).toContain("https://content.mcp.example.com");

    for (const badOrigin of [
      "null",
      "javascript:alert(1)",
      "file:///etc/passwd",
      "ftp://mcp.example.com",
      "not a url",
      "",
    ]) {
      const snippet = buildMcpSnippet({
        client: "claude-code",
        transport: "remote",
        project: "docs",
        origin: badOrigin,
      });
      expect(snippet.code).toContain("'https://content.mcp.example.com/mcp'");
      expect(snippet.usesPlaceholderOrigin).toBe(true);
    }

    const stripped = buildMcpSnippet({
      client: "cursor",
      transport: "remote",
      project: "docs",
      origin: "https://content.mcp.acme.test/ignored?a=1#frag",
    });
    expect(JSON.parse(stripped.code)).toEqual({
      mcpServers: {
        "liberty-docs": { url: "https://content.mcp.acme.test/mcp" },
      },
    });
    expect(stripped.usesPlaceholderOrigin).toBe(false);
  });

  it("shell-quotes interpolated arguments in claude mcp add commands", () => {
    const trickyProject = "a'b $(whoami) `id`; echo";
    const remote = buildMcpSnippet({
      client: "claude-code",
      transport: "remote",
      project: trickyProject,
      origin: "https://content.mcp.acme.test",
    });
    expect(remote.code).toBe(
      "claude mcp add --transport http 'liberty-a'\\''b $(whoami) `id`; echo' 'https://content.mcp.acme.test/mcp'",
    );

    const stdio = buildMcpSnippet({
      client: "claude-code",
      transport: "stdio",
      project: trickyProject,
      origin: "https://content.mcp.acme.test",
    });
    expect(stdio.code).toContain(
      "claude mcp add --transport stdio 'liberty-a'\\''b $(whoami) `id`; echo' \\",
    );
    expect(stdio.code).toContain(
      "-- liberty mcp --stdio --content-project 'a'\\''b $(whoami) `id`; echo'",
    );
  });
});

describe("McpActivityCard", () => {
  const sampleEvents: AuditAuditSummary[] = [
    {
      eventId: "019b2e32-b800-7a1a-8c31-000000000002",
      at: "2026-12-20T01:00:00Z",
      actorKind: "user",
      frontEnd: "mcp",
      command: "project.get",
      outcome: "applied",
    },
    {
      eventId: "019b2e32-b800-7a1a-8c31-000000000001",
      at: "2026-12-20T00:59:00Z",
      actorKind: "user",
      frontEnd: "http",
      command: "token.create",
      outcome: "applied",
    },
  ];

  it("filters MCP and content policy events cleanly", () => {
    expect(filterMcpEvents(sampleEvents, "mcp").map((e) => e.command)).toEqual(["project.get"]);
    expect(filterMcpEvents(sampleEvents, "all")).toHaveLength(2);
  });

  it("never calls audit.list for non-instance-admin callers", async () => {
    const { queryClient, api, request } = harness();
    await mount(
      <QueryClientProvider client={queryClient}>
        <McpActivityCard api={api} isInstanceAdmin={false} />
      </QueryClientProvider>,
    );
    expect(request).not.toHaveBeenCalled();
    expect(document.body.textContent).toContain("restricted to instance administrators");
  });

  it("loads and filters audit.list for instance admins on /projects/$projectId/mcp", async () => {
    await openConsole("projects/p1/mcp", async (req) => {
      if (req.url.endsWith("principal.me")) {
        return success({
          kind: "user",
          id: "admin",
          instanceAdmin: true,
          organizations: [],
          projects: [
            {
              project: "p1",
              roles: ["administrator"],
              assignableRoles: [],
              reads: ["project.get"],
              writes: ["project.content_policy.set"],
            },
          ],
          readRequirements: [],
          writeRequirements: [],
        });
      }
      if (req.url.endsWith("project.get")) {
        return success({
          id: "p1",
          organizationId: "acme",
          displayName: "Site",
          contentMcpPolicy: "drafts",
        });
      }
      if (req.url.endsWith("audit.list")) return success(sampleEvents);
      return success([]);
    });

    await settle(() => expect(document.body.textContent).toContain("project.get"));
    expect(document.body.textContent).not.toContain("token.create");

    await click(buttonByText("All recent"));
    expect(document.body.textContent).toContain("token.create");
  });
});
