import { QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { ConsoleError } from "@/app/session";
import { answer } from "@/features/confirm/confirm";
import { OneTimeSecret } from "@/features/one-time-secret";
import { createToken, deleteToken } from "@/features/tokens/commands";
import { CreateTokenForm } from "@/features/tokens/create-form";
import { checkToken, expiryOf, tokenRoles } from "@/features/tokens/form";
import { TokenDetail, TokenItem } from "@/features/tokens/token-detail";
import { writeMessage } from "@/features/writes";
import type { TokenRobot } from "@/generated/types.gen";
import { bare } from "./markup";
import { harness, planned, refused, run, success } from "./query-harness";
import { invalidatedReads, planOf, seedReads } from "./write-harness";

const roles = [
  { name: "administrator", title: "Administrator", appliesToRobots: true },
  { name: "developer", title: "Developer", appliesToRobots: false },
  { name: "editor", title: "Editor", appliesToRobots: true },
];
const robot = {
  id: "r0123",
  project: "p1",
  label: "Deploy preview",
  roles: ["editor"],
  createdAt: "2026-12-17T10:00:00Z",
  expiresAt: null,
  lastUsedAt: null,
};
const token = `${"f".repeat(60)}0123`;
const plan = planOf("token.create", "r0123", { id: "r0123", roles: ["editor"] });
const question = {
  command: "token.delete",
  subject: "r0123",
  place: "p1",
  identity: "created:1734393600000000",
};

describe("token form validation", () => {
  it("offers only the roles a token may hold", () => {
    expect(tokenRoles(roles).map(({ name }) => name)).toEqual(["administrator", "editor"]);
  });

  const now = new Date("2026-12-18T12:00:00Z");
  const draft = { label: "  Deploy preview ", role: "editor", expires: "" };

  it("accepts a trimmed label and one token role", () => {
    expect(checkToken("p1", draft, roles, now)).toEqual({
      ok: true,
      input: { project: "p1", label: "Deploy preview", roles: ["editor"] },
    });
  });

  it("sends an expiry as the start of the chosen day in UTC", () => {
    expect(checkToken("p1", { ...draft, expires: "2027-01-31" }, roles, now)).toMatchObject({
      ok: true,
      input: { expires_at: "2027-01-31T00:00:00Z" },
    });
    expect(expiryOf("2027-01-31")).toBe("2027-01-31T00:00:00Z");
  });

  it.each([
    ["", "editor", "", "label"],
    ["   ", "editor", "", "label"],
    ["x".repeat(201), "editor", "", "label"],
    ["CI", "", "", "role"],
    ["CI", "developer", "", "role"],
    ["CI", "owner", "", "role"],
    ["CI", "editor", "2026-12-18", "expires"],
    ["CI", "editor", "2026-12-01", "expires"],
    ["CI", "editor", "2027-13-45", "expires"],
    ["CI", "editor", "tomorrow", "expires"],
  ])("rejects label %j with role %j and expiry %j on %s", (label, role, expires, field) => {
    const check = checkToken("p1", { label, role, expires }, roles, now);
    expect(check.ok).toBe(false);
    if (!check.ok) expect(Object.keys(check.errors)).toEqual([field]);
  });

  it("lists token roles only, marks those above your own and offers an expiry", () => {
    const { queryClient, api } = harness();
    const markup = renderToStaticMarkup(
      <QueryClientProvider client={queryClient}>
        <CreateTokenForm
          api={api}
          queryClient={queryClient}
          project="p1"
          roles={roles}
          ceiling={new Set(["editor", "viewer"])}
          reveal={vi.fn()}
        />
      </QueryClientProvider>,
    );
    expect(markup).toContain('<option value="editor">Editor</option>');
    expect(markup).toContain(
      '<option value="administrator" disabled="">Administrator (above your role)</option>',
    );
    expect(markup).not.toContain("developer");
    expect(markup).toContain("Roles above your own cannot be chosen.");
    expect(markup).toContain('type="date"');
  });

  it("says when your roles here assign none", () => {
    const { queryClient, api } = harness();
    const markup = renderToStaticMarkup(
      <QueryClientProvider client={queryClient}>
        <CreateTokenForm
          api={api}
          queryClient={queryClient}
          project="p1"
          roles={roles}
          ceiling={new Set()}
          reveal={vi.fn()}
        />
      </QueryClientProvider>,
    );
    expect(markup).toContain(
      '<option value="editor" disabled="">Editor (above your role)</option>',
    );
    expect(markup).toContain("Your roles here let you assign none");
  });
});

describe("token secrets", () => {
  it("plans first, then hands the token only to the view and never to a cache or log", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    const reveal = vi.fn();
    const log = vi.spyOn(console, "log");
    request
      .mockResolvedValueOnce(planned(plan))
      .mockResolvedValueOnce(success({ ...robot, token }));
    const options = createToken(api, queryClient, reveal);
    const input = { project: "p1", label: "Deploy preview", roles: ["editor"] };
    expect(await run(queryClient, options, { input, dryRun: true })).toEqual({
      kind: "planned",
      plan,
    });
    expect(reveal).not.toHaveBeenCalled();
    expect(invalidatedReads(queryClient)).toEqual([]);
    expect(await run(queryClient, options, { input, dryRun: false })).toEqual({
      kind: "created",
      robot,
    });
    expect(reveal).toHaveBeenCalledExactlyOnceWith({ robot, token });
    const cached = [
      ...queryClient
        .getMutationCache()
        .getAll()
        .map((mutation) => mutation.state),
      ...queryClient
        .getQueryCache()
        .getAll()
        .map((query) => query.state),
    ];
    expect(JSON.stringify(cached)).not.toContain(token);
    expect(log).not.toHaveBeenCalled();
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "tokenList"]);
  });

  it("shows the token once with a copy button and no other copy", () => {
    const markup = renderToStaticMarkup(
      <OneTimeSecret
        label="API token"
        noun="token"
        heading="Token for CI"
        secret={token}
        onDone={vi.fn()}
      >
        Copy it now.
      </OneTimeSecret>,
    );
    expect(markup).toContain('aria-label="API token"');
    expect(markup).toContain(`value="${token}"`);
    expect(markup.split(token)).toHaveLength(2);
    expect(markup).toContain(">Copy token</button>");
    expect(markup).toContain(">Done</button>");
  });

  it("explains a role above your own like any hidden target", async () => {
    const { queryClient, api, request } = harness();
    const reveal = vi.fn();
    request.mockResolvedValueOnce(
      new Response(null, { status: 404, headers: { "X-Liberty-Session": "active" } }),
    );
    const failed = run(queryClient, createToken(api, queryClient, reveal), {
      input: { project: "p1", label: "CI", roles: ["administrator"] },
      dryRun: false,
    });
    expect(writeMessage(await failed.catch((error: unknown) => error))).toBe(
      "Not found or not permitted.",
    );
    expect(reveal).not.toHaveBeenCalled();
  });

  it.each([
    [new ConsoleError(400, "x"), "The server refused these values. Check them and try again."],
    [new ConsoleError(429, "x"), "Too many attempts. Wait before trying again."],
  ])("explains a refused write", (error, message) => {
    expect(writeMessage(error)).toBe(message);
  });
});

describe("deleting a token", () => {
  it("asks first, then sends the typed id with the question's identity", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request
      .mockResolvedValueOnce(refused({ confirmation: question }))
      .mockResolvedValueOnce(success(null));
    const options = deleteToken(api, queryClient);
    const target = { project: "p1", robot: "r0123" };
    expect(await run(queryClient, options, target)).toEqual({ kind: "confirm", question });
    expect(invalidatedReads(queryClient)).toEqual([]);
    const confirm = answer(question, "r0123");
    expect(await run(queryClient, options, { ...target, confirm })).toEqual({ kind: "done" });
    expect(await request.mock.calls[1]?.[0].json()).toEqual({
      input: target,
      confirm: { subject: "r0123", identity: question.identity },
    });
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "tokenList"]);
  });

  it("reports a stale answer and rereads the tokens", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request.mockResolvedValueOnce(refused({ code: "confirmationStale", message: "changed" }));
    const outcome = await run(queryClient, deleteToken(api, queryClient), {
      project: "p1",
      robot: "r0123",
      confirm: answer(question, "r0123"),
    });
    expect(outcome).toEqual({ kind: "stale" });
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "tokenList"]);
  });

  it("lists a token by label, id and role titles, never a secret", () => {
    const shown = bare(renderToStaticMarkup(<TokenItem robot={robot} roles={roles} />));
    expect(shown).toContain("<span>Deploy preview</span><span><code>r0123</code>");
    expect(shown).toContain('<span data-tone="neutral">Editor</span>');
    expect(shown).not.toContain("<button");
  });

  it("opens a token with its roles, creation day, lifetime and deletion", () => {
    const { queryClient, api } = harness();
    const detail = (shown: TokenRobot) =>
      bare(
        renderToStaticMarkup(
          <QueryClientProvider client={queryClient}>
            <TokenDetail api={api} queryClient={queryClient} robot={shown} roles={roles} />
          </QueryClientProvider>,
        ),
      );
    const shown = detail(robot);
    expect(shown).toContain("<dt>Label</dt><dd><span>Deploy preview</span></dd>");
    expect(shown).toContain('<span data-tone="neutral">Editor</span>');
    expect(shown).toContain("<dt>Created</dt><dd>17 Dec 2026</dd>");
    expect(shown).toContain("<dt>Expires</dt><dd>Never</dd>");
    expect(shown).toContain(
      '<button type="button" data-variant="destructive-ghost">Delete</button>',
    );
    const expiring = { ...robot, expiresAt: "2027-01-31T00:00:00Z" };
    expect(detail(expiring)).toContain("<dt>Expires</dt><dd>31 Jan 2027</dd>");
  });
});
