import { QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { approveRequest, declineRequest } from "@/features/access-requests/queries";
import { RequestRow } from "@/features/access-requests/request-row";
import { RequestUrl } from "@/features/access-requests/request-url";
import { maxNote, requestUrl } from "@/features/access-requests/text";
import type { AccessRequestAccessRequest } from "@/generated/types.gen";
import { age } from "@/ui/dates";
import { bare } from "./markup";
import { harness, run, success } from "./query-harness";

const roles = [
  { name: "editor", title: "Editor", appliesToRobots: true },
  { name: "viewer", title: "Viewer", appliesToRobots: true },
];
const request: AccessRequestAccessRequest = {
  id: "req1",
  project: "p1",
  requestedBy: "u42",
  type: "role",
  requestedRole: "editor",
  note: "Please let me edit",
  requestUrl: "https://studio.example.test/desk",
  status: "pending",
  createdAt: "2026-12-14T12:00:00Z",
  updatedAt: "2026-12-14T12:00:00Z",
  updatedBy: "u42",
};

function row(
  changes: Partial<AccessRequestAccessRequest>,
  ceiling: ReadonlySet<string> = new Set(["editor", "viewer"]),
) {
  const { api, queryClient } = harness();
  return renderToStaticMarkup(
    <QueryClientProvider client={queryClient}>
      <RequestRow
        api={api}
        queryClient={queryClient}
        request={{ ...request, ...changes }}
        roles={roles}
        ceiling={ceiling}
        now={Date.parse("2026-12-17T12:00:00Z")}
      />
    </QueryClientProvider>,
  );
}

describe("request page addresses", () => {
  it.each([
    "https://studio.example.test/desk?x=1",
    "http://localhost:3333/desk",
    "http://127.0.0.1:3333/",
    "http://[::1]:3333/",
  ])("links %s", (raw) => {
    expect(requestUrl(raw).kind).toBe("link");
  });

  it.each([
    "javascript:alert(1)",
    "JAVASCRIPT:alert(1)",
    "data:text/html,<script>alert(1)</script>",
    "http://studio.example.test/",
    "http://localhost.evil.test/",
    "https://user:pass@studio.example.test/",
    "ftp://studio.example.test/",
    "not a url",
    "//studio.example.test",
    "",
  ])("keeps %j as text", (raw) => {
    expect(requestUrl(raw).kind).toBe("text");
  });

  it("keeps the host visible and isolates the opened page", () => {
    const markup = renderToStaticMarkup(<RequestUrl raw="https://studio.example.test/desk" />);
    expect(bare(markup)).toContain("From <strong>studio.example.test</strong>:");
    expect(markup).toContain('target="_blank"');
    expect(markup).toContain('rel="noopener noreferrer"');
    expect(markup).toContain('referrerPolicy="no-referrer"');
  });

  it("renders an unsafe address without a link and caps its length", () => {
    const raw = `javascript:${"a".repeat(1000)}`;
    const markup = renderToStaticMarkup(<RequestUrl raw={raw} />);
    expect(markup).not.toContain("<a");
    expect(markup).not.toContain("a".repeat(250));
  });
});

describe("request rows", () => {
  it("shows requester text as text, capped", () => {
    const markup = row({ note: `<img src=x onerror=alert(1)>${"n".repeat(maxNote * 2)}` });
    expect(markup).toContain("&lt;img src=x onerror=alert(1)&gt;");
    expect(markup).not.toContain("<img");
    expect(markup).not.toContain("n".repeat(maxNote));
    expect(markup).toContain("u42");
    expect(markup).toContain("Asks for Editor");
    expect(markup).toContain("3 days ago");
  });

  it("defaults the approval role to the requested one", () => {
    expect(row({})).toMatch(/<option value="editor" selected="">Editor<\/option>/);
    const access = row({ type: "access", requestedRole: null });
    expect(access).toContain('<option value="" selected="">Choose a role</option>');
    expect(bare(access)).toContain(
      '<button type="button" data-variant="primary" disabled="">Approve</button>',
    );
  });

  it("never preselects a requested role above the signed-in person's own", () => {
    const capped = row({}, new Set(["viewer"]));
    expect(capped).toContain('<option value="" selected="">Choose a role</option>');
    expect(capped).toContain(
      '<option value="editor" disabled="">Editor (above your role)</option>',
    );
  });

  it("offers no actions on an answered request", () => {
    expect(row({ status: "declined" })).not.toContain("Approve");
  });

  it("describes age from the server timestamp", () => {
    const now = Date.parse("2026-12-17T12:00:00Z");
    expect(age("2026-12-17T11:59:30Z", now)).toBe("just now");
    expect(age("2026-12-17T10:00:00Z", now)).toBe("2 hours ago");
    expect(age("2026-12-16T12:00:00Z", now)).toBe("yesterday");
  });
});

describe("answering", () => {
  const input = { project: "p1", request: "req1" };

  async function answered(send: (session: ReturnType<typeof harness>) => Promise<unknown>) {
    const session = harness();
    const invalidate = vi.spyOn(session.queryClient, "invalidateQueries");
    session.request.mockResolvedValueOnce(success({ ...request, status: "accepted" }));
    await send(session);
    expect(invalidate).toHaveBeenCalledOnce();
    const [sent] = session.request.mock.calls[0] ?? [];
    return { url: sent?.url, body: await sent?.json() };
  }

  it("approves with the chosen role and rereads membership data", async () => {
    const body = { input: { ...input, role: "viewer" } };
    const sent = await answered(({ api, queryClient }) =>
      run(queryClient, approveRequest(api, queryClient), { body }),
    );
    expect(sent.url).toMatch(/access_request\.approve$/);
    expect(sent.body).toMatchObject(body);
  });

  it("declines and rereads membership data", async () => {
    const sent = await answered(({ api, queryClient }) =>
      run(queryClient, declineRequest(api, queryClient), { body: { input } }),
    );
    expect(sent.url).toMatch(/access_request\.decline$/);
    expect(sent.body).toMatchObject({ input });
  });
});
