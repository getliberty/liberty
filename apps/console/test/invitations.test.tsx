import { QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { ConsoleError } from "@/app/session";
import { answer, confirmable } from "@/features/confirm/confirm";
import { checkInvite, maxEmailLength } from "@/features/invitations/form";
import { InviteForm } from "@/features/invitations/invite-form";
import { createInvite, reissueInvite } from "@/features/invitations/issue";
import { revokeMutation } from "@/features/invitations/revoke";
import { staleConfirmation, writeMessage } from "@/features/writes";
import { harness, planned, refused, run, success } from "./query-harness";

const roles = [
  { name: "administrator", title: "Administrator", appliesToRobots: true },
  { name: "editor", title: "Editor", appliesToRobots: true },
];
const invitation = {
  id: "inv1",
  project: "p1",
  email: "ada@example.test",
  roleName: "editor",
  status: "pending",
  createdAt: "2026-12-17T00:00:00Z",
  expiresAt: "2026-12-24T00:00:00Z",
};
const code = "accept-code-secret-0123456789";
const plan = {
  actor: { kind: "user", id: "u1" },
  front_end: "console",
  request_id: "019b2e32-b800-7a1a-8c31-000000000001",
  organization: null,
  project: "p1",
  command: "invite.create",
  target: "inv1",
  outcome: "applied",
  change: { before: null, after: { role: "editor" } },
};
const question = {
  command: "invite.revoke",
  subject: "inv1",
  place: "p1",
  identity: "created:1734393600000000",
};

describe("invite form validation", () => {
  it("accepts a trimmed address and an offered role", () => {
    expect(checkInvite("p1", { email: "  ada@example.test ", role: "editor" }, roles)).toEqual({
      ok: true,
      input: { project: "p1", email: "ada@example.test", role: "editor" },
    });
  });

  it("takes the longest address the server stores, and no longer one", () => {
    expect(maxEmailLength).toBe(254);
    const longest = `${"a".repeat(254 - "@x.test".length)}@x.test`;
    expect(checkInvite("p1", { email: longest, role: "editor" }, roles).ok).toBe(true);
    expect(checkInvite("p1", { email: `a${longest}`, role: "editor" }, roles).ok).toBe(false);
  });

  it("enforces UTF-8 byte limits on multi-byte addresses", () => {
    // Each `é` is 2 UTF-8 bytes but 1 UTF-16 code unit.
    const suffix = "@a.co"; // 5 bytes
    const fits = `${"é".repeat(124)}${suffix}`; // 248 + 5 = 253 bytes (129 chars)
    const tooLong = `${"é".repeat(125)}${suffix}`; // 250 + 5 = 255 bytes (130 chars)
    expect(checkInvite("p1", { email: fits, role: "editor" }, roles).ok).toBe(true);
    expect(checkInvite("p1", { email: tooLong, role: "editor" }, roles).ok).toBe(false);
  });

  // What the server's `EmailAddress` refuses, refused here by its contract: empty, malformed
  // shapes (oracle cases), control characters (NUL included), and overlong addresses.
  it.each([
    ["", "editor", "email"],
    ["not-an-email", "editor", "email"],
    ["not an email", "editor", "email"],
    ["user@", "editor", "email"],
    ["user@localhost", "editor", "email"],
    ["@example.test", "editor", "email"],
    ["ada\u0000@example.test", "editor", "email"],
    ["ada\t@example.test", "editor", "email"],
    ["ada@exa\nmple.test", "editor", "email"],
    ["ada\u007f@example.test", "editor", "email"],
    [`${"a".repeat(250)}@x.test`, "editor", "email"],
    ["ada@example.test", "", "role"],
    ["ada@example.test", "owner", "role"],
  ])("rejects %j with role %j on %s", (email, role, field) => {
    const check = checkInvite("p1", { email, role }, roles);
    expect(check.ok).toBe(false);
    if (!check.ok) expect(Object.keys(check.errors)).toEqual([field]);
  });
});

describe("invite codes", () => {
  it("plans first, then hands the code only to the view and never to the query cache", async () => {
    const { queryClient, api, request } = harness();
    const reveal = vi.fn();
    const log = vi.spyOn(console, "log");
    request
      .mockResolvedValueOnce(planned(plan))
      .mockResolvedValueOnce(success({ invitation, code }));
    const options = createInvite(api, queryClient, reveal);
    const input = { project: "p1", email: "ada@example.test", role: "editor" };
    expect(await run(queryClient, options, { input, dryRun: true })).toEqual({
      kind: "planned",
      plan,
    });
    expect(reveal).not.toHaveBeenCalled();
    expect(await request.mock.calls[0]?.[0].json()).toEqual({ input, dryRun: true });
    const issued = await run(queryClient, options, { input, dryRun: false });
    expect(issued).toEqual({ kind: "issued", invitation });
    expect(reveal).toHaveBeenCalledExactlyOnceWith({ invitationId: "inv1", code });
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
    expect(JSON.stringify(cached)).not.toContain(code);
    expect(log).not.toHaveBeenCalled();
  });

  it.each(["sent", "failed", undefined])(
    "reissues with a new code shown once after email handoff %s",
    async (delivery) => {
      const { queryClient, api, request } = harness();
      const reveal = vi.fn();
      request.mockResolvedValueOnce(success({ invitation, code: "second-code", delivery }));
      await run(queryClient, reissueInvite(api, queryClient, reveal), {
        project: "p1",
        invite: "inv1",
      });
      expect(reveal).toHaveBeenCalledWith({ invitationId: "inv1", code: "second-code", delivery });
      expect(await request.mock.calls[0]?.[0].json()).toEqual({
        input: { project: "p1", invite: "inv1" },
      });
      expect(JSON.stringify(queryClient.getMutationCache().getAll()[0]?.state)).not.toContain(
        "second-code",
      );
    },
  );
});

describe("after a write", () => {
  it("invalidates members, invitations, access requests, your roles and activity only", async () => {
    const { queryClient, api, request } = harness();
    const reads = [
      "memberList",
      "inviteList",
      "accessRequestList",
      "principalMe",
      "auditList",
      "projectGet",
    ];
    for (const _id of reads) queryClient.setQueryData([{ _id, baseUrl: "x" }], { result: [] });
    request.mockResolvedValueOnce(success({ invitation, code }));
    await run(queryClient, createInvite(api, queryClient, vi.fn()), {
      input: { project: "p1", email: "ada@example.test", role: "editor" },
      dryRun: false,
    });
    const stale = queryClient
      .getQueryCache()
      .getAll()
      .filter((query) => query.state.isInvalidated)
      .map((query) => (query.queryKey[0] as { _id: string })._id);
    expect(stale).toEqual(reads.slice(0, 5));
  });

  it.each([
    [new ConsoleError(404, "x"), "Not found or not permitted."],
    [new ConsoleError(429, "x"), "Too many attempts. Wait before trying again."],
    [new ConsoleError(500, "x"), "The change could not be saved. Try again."],
  ])("explains a refused write", (error, message) => {
    expect(writeMessage(error)).toBe(message);
  });

  it("shows a conflict's own message", async () => {
    const { queryClient, api, request } = harness();
    const message = "Invitation inv1 is already pending for this address.";
    request.mockResolvedValueOnce(refused({ code: "conflict", message }));
    const failed = run(queryClient, createInvite(api, queryClient, vi.fn()), {
      input: { project: "p1", email: "ada@example.test", role: "editor" },
      dryRun: true,
    });
    await expect(failed).rejects.toThrow(message);
    expect(writeMessage(await failed.catch((error: unknown) => error))).toBe(message);
  });
});

describe("revoking", () => {
  it("asks first, then sends the typed id with the question's identity", async () => {
    const { queryClient, api, request } = harness();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    request
      .mockResolvedValueOnce(refused({ confirmation: question }))
      .mockResolvedValueOnce(success(null));
    const options = revokeMutation(api, queryClient);
    const target = { project: "p1", invite: "inv1" };
    expect(await run(queryClient, options, target)).toEqual({ kind: "confirm", question });
    expect(invalidate).not.toHaveBeenCalled();
    expect(confirmable(question, "inv")).toBe(false);
    expect(confirmable(question, " inv1 ")).toBe(true);
    const confirm = answer(question, " inv1 ");
    expect(await run(queryClient, options, { ...target, confirm })).toEqual({ kind: "done" });
    expect(await request.mock.calls[1]?.[0].json()).toMatchObject({
      input: target,
      confirm: { subject: "inv1", identity: question.identity },
    });
    expect(invalidate).toHaveBeenCalledOnce();
  });

  it("reports a stale confirmation and rereads the invitations", async () => {
    const { queryClient, api, request } = harness();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    request.mockResolvedValueOnce(
      refused({ code: "confirmationStale", message: "The invitation changed." }),
    );
    const outcome = await run(queryClient, revokeMutation(api, queryClient), {
      project: "p1",
      invite: "inv1",
      confirm: answer(question, "inv1"),
    });
    expect(outcome).toEqual({ kind: "stale" });
    expect(invalidate).toHaveBeenCalledOnce();
    expect(staleConfirmation).toBe("This changed since you confirmed; review it again.");
  });

  it("treats a malformed 409 as a failure, not a question", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(refused({ confirmation: { subject: "inv1" } }));
    await expect(
      run(queryClient, revokeMutation(api, queryClient), { project: "p1", invite: "inv1" }),
    ).rejects.toThrow("Could not load console data");
  });
});

describe("invite form", () => {
  it("marks the roles above the signed-in person's own", () => {
    const { queryClient, api } = harness();
    const markup = renderToStaticMarkup(
      <QueryClientProvider client={queryClient}>
        <InviteForm
          api={api}
          queryClient={queryClient}
          project="p1"
          roles={roles}
          ceiling={new Set(["editor"])}
          reveal={vi.fn()}
        />
      </QueryClientProvider>,
    );
    expect(markup).toContain(
      '<option value="administrator" disabled="">Administrator (above your role)</option>',
    );
    expect(markup).toContain('<option value="editor">Editor</option>');
    expect(markup).toContain("The server checks every change again.");
  });
});
