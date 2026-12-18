import { QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { ConsoleError } from "@/app/session";
import { answer } from "@/features/confirm/confirm";
import { AddOriginForm, CredentialsChoice } from "@/features/cors/add-form";
import { addOrigin, deleteOrigin } from "@/features/cors/commands";
import { checkOrigin, serverFields } from "@/features/cors/form";
import { OriginRow } from "@/features/cors/origin-row";
import { withRefusal, writeMessage } from "@/features/writes";
import { bare } from "./markup";
import { harness, planned, refused, run, success } from "./query-harness";
import { invalidatedReads, planOf, seedReads } from "./write-harness";

const origin = {
  id: 7,
  origin: "https://studio.example",
  allowCredentials: true,
  project: "p1",
  createdAt: "2026-12-17T10:00:00Z",
};
const plan = planOf("cors.add", "p1", { origin: origin.origin, allowCredentials: true });
const question = { command: "cors.delete", subject: "7", place: "p1", identity: "key:7" };

describe("origin hints", () => {
  it.each([
    "https://studio.example",
    "https://Studio.Example:443/",
    "http://localhost:3333",
    "https://*.example.com",
    "https://example.com:*",
    "*",
    "null",
    "file:///*",
  ])("lets the server decide %s", (value) => {
    expect(checkOrigin("p1", { origin: ` ${value} `, allowCredentials: false })).toEqual({
      ok: true,
      input: { project: "p1", origin: value, allow_credentials: false },
    });
  });

  // What the server's origin model refuses for its shape (`CorsOrigin::parse`), refused here by
  // its contract: no scheme, a path, user info, a query, a fragment, more than it stores.
  it.each([
    "",
    "studio.example",
    "https://studio.example/path",
    "https://user:secret@studio.example",
    "https://studio.example?x=1",
    "https://studio.example#top",
    `https://${"a".repeat(2048)}`,
  ])("refuses %j by the server's rule before any request", (value) => {
    const check = checkOrigin("p1", { origin: value, allowCredentials: false });
    expect(check.ok).toBe(false);
    if (!check.ok) expect(Object.keys(check.errors)).toEqual(["origin"]);
  });

  it("leaves every origin with credentials to the server, and shows its refusal at the box", async () => {
    expect(checkOrigin("p1", { origin: "*", allowCredentials: true }).ok).toBe(true);
    const { queryClient, api, request } = harness();
    const message = 'A blanket wildcard origin "*" cannot allow credentials.';
    request.mockResolvedValueOnce(
      refused({ code: "invalid", field: "allow_credentials", message }, 400),
    );
    const failed = await run(queryClient, addOrigin(api, queryClient), {
      input: { project: "p1", origin: "*", allow_credentials: true },
      dryRun: true,
    }).catch((error: unknown) => error);
    expect(withRefusal(failed, serverFields, {})).toEqual({
      errors: { allowCredentials: message },
    });
  });
});

describe("the credentials warning", () => {
  it("appears only while credentials are allowed", () => {
    const on = renderToStaticMarkup(<CredentialsChoice checked onChange={vi.fn()} />);
    expect(on).toContain('role="note" data-tone="warning"');
    expect(on).toContain("act as them in this project");
    const off = renderToStaticMarkup(<CredentialsChoice checked={false} onChange={vi.fn()} />);
    expect(off).not.toContain("warning");
  });

  it("starts unticked, without the warning", () => {
    const { queryClient, api } = harness();
    const markup = renderToStaticMarkup(
      <QueryClientProvider client={queryClient}>
        <AddOriginForm api={api} queryClient={queryClient} project="p1" />
      </QueryClientProvider>,
    );
    expect(markup).toMatch(
      /role="checkbox"[^>]* aria-checked="false"[^>]* aria-labelledby="([^"]+)".*<span id="\1">Allow credentials<\/span>/,
    );
    expect(markup).not.toContain("warning");
    expect(markup).toContain(">Review origin</button>");
  });
});

describe("adding an origin", () => {
  it("plans first, then adds and rereads the origins and activity only", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request.mockResolvedValueOnce(planned(plan)).mockResolvedValueOnce(success(origin));
    const options = addOrigin(api, queryClient);
    const input = { project: "p1", origin: origin.origin, allow_credentials: true };
    expect(await run(queryClient, options, { input, dryRun: true })).toEqual({
      kind: "planned",
      plan,
    });
    expect(invalidatedReads(queryClient)).toEqual([]);
    expect(await request.mock.calls[0]?.[0].json()).toEqual({ input, dryRun: true });
    expect(await run(queryClient, options, { input, dryRun: false })).toEqual({
      kind: "added",
      origin,
    });
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "corsList"]);
  });

  it("shows a listed origin as the server words it", async () => {
    const { queryClient, api, request } = harness();
    const message = "Duplicate origin already exists for this project";
    request.mockResolvedValueOnce(refused({ code: "conflict", message }));
    const failed = run(queryClient, addOrigin(api, queryClient), {
      input: { project: "p1", origin: origin.origin },
      dryRun: false,
    });
    expect(writeMessage(await failed.catch((error: unknown) => error))).toBe(message);
  });

  it.each([
    [new ConsoleError(400, "x"), "The server refused these values. Check them and try again."],
    [new ConsoleError(404, "x"), "Not found or not permitted."],
    [new ConsoleError(429, "x"), "Too many attempts. Wait before trying again."],
  ])("explains a refused write", (error, message) => {
    expect(writeMessage(error)).toBe(message);
  });
});

describe("deleting an origin", () => {
  it("asks first, then sends the typed id with the question's identity", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request
      .mockResolvedValueOnce(refused({ confirmation: question }))
      .mockResolvedValueOnce(success(null));
    const options = deleteOrigin(api, queryClient);
    const target = { project: "p1", id: 7 };
    expect(await run(queryClient, options, target)).toEqual({ kind: "confirm", question });
    expect(invalidatedReads(queryClient)).toEqual([]);
    const confirm = answer(question, "7");
    expect(await run(queryClient, options, { ...target, confirm })).toEqual({ kind: "done" });
    expect(await request.mock.calls[1]?.[0].json()).toEqual({
      input: target,
      confirm: { subject: "7", identity: "key:7" },
    });
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "corsList"]);
  });

  it("reports a stale answer and rereads the origins", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request.mockResolvedValueOnce(refused({ code: "confirmationStale", message: "changed" }));
    const outcome = await run(queryClient, deleteOrigin(api, queryClient), {
      project: "p1",
      id: 7,
      confirm: answer(question, "7"),
    });
    expect(outcome).toEqual({ kind: "stale" });
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "corsList"]);
  });

  it("lists an origin with its credentials and a delete", () => {
    const { queryClient, api } = harness();
    const markup = renderToStaticMarkup(
      <QueryClientProvider client={queryClient}>
        <OriginRow api={api} queryClient={queryClient} origin={origin} />
      </QueryClientProvider>,
    );
    const shown = bare(markup);
    expect(shown).toContain("<td><span>https://studio.example</span><span><code>7</code>");
    expect(shown).toContain('aria-label="Copy origin id 7"');
    expect(shown).toContain('<span data-tone="warning">Credentials allowed</span>');
    expect(shown).toContain("<td>17 Dec 2026</td>");
    expect(shown).toContain(
      '<button type="button" data-variant="destructive-ghost">Delete</button>',
    );
  });
});
