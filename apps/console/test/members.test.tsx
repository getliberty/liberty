import { QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { answer } from "@/features/confirm/confirm";
import { ConfirmForm } from "@/features/confirm/confirm-dialog";
import { removeMutation, setRoleMutation } from "@/features/members/change";
import { ProjectMemberDetail } from "@/features/members/project-member";
import { writeMessage } from "@/features/writes";
import { bare } from "./markup";
import { harness, planned, refused, run, success } from "./query-harness";

const roles = [
  { name: "administrator", title: "Administrator", appliesToRobots: true },
  { name: "viewer", title: "Viewer", appliesToRobots: true },
];
const member = { userId: "u-ed", roleName: "administrator" };
const plan = {
  actor: { kind: "user", id: "u1" },
  front_end: "console",
  request_id: "019b2e32-b800-7a1a-8c31-000000000002",
  organization: null,
  project: "p1",
  command: "member.set_role",
  target: "u-ed",
  outcome: "applied",
  change: {
    before: { user: "u-ed", role: "administrator" },
    after: { user: "u-ed", role: "viewer" },
  },
};
const question = {
  command: "member.remove",
  subject: "u-ed",
  place: "p1",
  identity: "created:1734393600000000",
};
const lastAdmin =
  "this is the project's last administrator; make another member an administrator first";

describe("changing a role", () => {
  it("plans first, then applies and rereads the members", async () => {
    const { queryClient, api, request } = harness();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    request
      .mockResolvedValueOnce(planned(plan))
      .mockResolvedValueOnce(success({ userId: "u-ed", roleName: "viewer" }));
    const options = setRoleMutation(api, queryClient);
    const input = { project: "p1", user: "u-ed", role: "viewer" };
    expect(await run(queryClient, options, { input, dryRun: true })).toEqual({
      kind: "planned",
      plan,
    });
    expect(invalidate).not.toHaveBeenCalled();
    expect(await request.mock.calls[0]?.[0].json()).toEqual({ input, dryRun: true });
    expect(await run(queryClient, options, { input, dryRun: false })).toEqual({
      kind: "changed",
      member: { userId: "u-ed", roleName: "viewer" },
    });
    expect(new URL(request.mock.calls[1]?.[0].url ?? "").pathname).toBe(
      "/console/api/v1/commands/member.set_role",
    );
    expect(invalidate).toHaveBeenCalledOnce();
  });

  it("shows the last-administrator refusal as the server words it", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(refused({ code: "conflict", message: lastAdmin }));
    const failed = run(queryClient, setRoleMutation(api, queryClient), {
      input: { project: "p1", user: "u-ed", role: "viewer" },
      dryRun: true,
    });
    expect(writeMessage(await failed.catch((error: unknown) => error))).toBe(lastAdmin);
  });
});

describe("removing a member", () => {
  it("asks first, then sends the typed id with the question's identity", async () => {
    const { queryClient, api, request } = harness();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    request
      .mockResolvedValueOnce(refused({ confirmation: question }))
      .mockResolvedValueOnce(success(null));
    const options = removeMutation(api, queryClient);
    const target = { project: "p1", user: "u-ed" };
    expect(await run(queryClient, options, target)).toEqual({ kind: "confirm", question });
    expect(invalidate).not.toHaveBeenCalled();
    const confirm = answer(question, " u-ed ");
    expect(await run(queryClient, options, { ...target, confirm })).toEqual({ kind: "done" });
    expect(await request.mock.calls[1]?.[0].json()).toEqual({
      input: target,
      confirm: { subject: "u-ed", identity: question.identity },
    });
    expect(invalidate).toHaveBeenCalledOnce();
  });

  it("reports a stale answer and a last-administrator refusal without removing", async () => {
    const { queryClient, api, request } = harness();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    request
      .mockResolvedValueOnce(refused({ code: "confirmationStale", message: "changed" }))
      .mockResolvedValueOnce(refused({ code: "conflict", message: lastAdmin }));
    const options = removeMutation(api, queryClient);
    const request_ = { project: "p1", user: "u-ed", confirm: answer(question, "u-ed") };
    expect(await run(queryClient, options, request_)).toEqual({ kind: "stale" });
    expect(invalidate).toHaveBeenCalledOnce();
    expect(await run(queryClient, options, request_)).toEqual({
      kind: "refused",
      message: lastAdmin,
    });
    expect(invalidate).toHaveBeenCalledOnce();
  });
});

describe("member screen", () => {
  function screen(ceiling: ReadonlySet<string>) {
    const { queryClient, api } = harness();
    return renderToStaticMarkup(
      <QueryClientProvider client={queryClient}>
        <ProjectMemberDetail
          api={api}
          queryClient={queryClient}
          project="p1"
          member={member}
          roles={roles}
          ceiling={ceiling}
        />
      </QueryClientProvider>,
    );
  }

  it("offers the project's roles with the current one chosen and nothing to apply yet", () => {
    const markup = screen(new Set(["administrator", "viewer"]));
    const shown = bare(markup);
    expect(shown).toContain("<code>u-ed</code>");
    expect(shown).toContain('<span data-tone="neutral">Administrator</span>');
    expect(shown).toContain('<option value="administrator" selected="">Administrator</option>');
    expect(shown).toContain(
      '<button type="submit" data-variant="secondary" disabled="">Review role change</button>',
    );
    expect(shown).toContain('data-variant="destructive-ghost">Remove</button>');
  });

  it("marks roles above the signed-in person's own", () => {
    const markup = screen(new Set(["viewer"]));
    expect(markup).toContain(
      '<option value="administrator" disabled="" selected="">Administrator (above your role)</option>',
    );
    expect(markup).toContain('<option value="viewer">Viewer</option>');
    expect(markup).toContain("Roles above your own cannot be chosen.");
  });

  // The dialog itself portals into the page; its form is what waits for the typed id.
  it("waits for the typed id before the destructive button works", () => {
    const markup = bare(
      renderToStaticMarkup(
        <ConfirmForm
          question={question}
          title="Remove member"
          pending={false}
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />,
      ),
    );
    expect(markup).toMatch(/<label for="([^"]+)">Type u-ed to confirm<\/label><input id="\1"/);
    expect(markup).toContain(
      '<button type="submit" data-variant="destructive" disabled="">Remove member</button>',
    );
  });
});
