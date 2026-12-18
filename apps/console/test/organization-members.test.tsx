import { QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { ConsoleError } from "@/app/session";
import { answer } from "@/features/confirm/confirm";
import { organizationCeiling, projectCeiling } from "@/features/me/ceiling";
import {
  removeOrganizationMemberMutation,
  setOrganizationRoleMutation,
} from "@/features/members/change";
import {
  OrganizationMemberDetail,
  organizationRoles,
} from "@/features/members/organization-member";
import { writeMessage } from "@/features/writes";
import type { PrincipalStanding } from "@/generated/types.gen";
import { bare } from "./markup";
import { harness, planned, refused, run, success } from "./query-harness";
import { invalidatedReads, planOf, seedReads } from "./write-harness";

const standing: PrincipalStanding = {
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
      writes: ["org_member.set_role", "org_member.remove"],
      projectWrites: [],
    },
  ],
  projects: [
    {
      project: "p1",
      roles: ["editor"],
      assignableRoles: ["editor", "contributor", "viewer"],
      reads: [],
      writes: [],
    },
  ],
  readRequirements: [],
  writeRequirements: [],
};
const member = { userId: "u-m", roleName: "member" };
const input = { organization: "acme", user: "u-m", role: "administrator" };
const plan = planOf("org_member.set_role", "u-m", { user: "u-m", role: "administrator" });
const question = {
  command: "org_member.remove",
  subject: "u-m",
  place: "acme",
  identity: "created:1734393600000000",
};
const lastAdmin =
  "this is the organization's last administrator; make another member an administrator first";

describe("the signed-in person's ceiling", () => {
  it("reads the assignable roles the server names, and none where they hold no role", () => {
    expect([...projectCeiling(standing, "p1")]).toEqual(["editor", "contributor", "viewer"]);
    expect(projectCeiling(standing, "p2").size).toBe(0);
    expect([...organizationCeiling(standing, "acme")]).toEqual(["administrator", "member"]);
    expect(organizationCeiling(standing, "rival").size).toBe(0);
  });

  it("offers organization roles from the ceiling, keeping a current role above it", () => {
    expect(organizationRoles(new Set(["administrator", "member"]), "member")).toEqual([
      { name: "administrator", title: "administrator" },
      { name: "member", title: "member" },
    ]);
    expect(organizationRoles(new Set(["member"]), "administrator")).toEqual([
      { name: "member", title: "member" },
      { name: "administrator", title: "administrator" },
    ]);
  });
});

describe("changing an organization role", () => {
  it("plans first, then applies and rereads the members, your roles and activity", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request
      .mockResolvedValueOnce(planned(plan))
      .mockResolvedValueOnce(success({ userId: "u-m", roleName: "administrator" }));
    const options = setOrganizationRoleMutation(api, queryClient);
    expect(await run(queryClient, options, { input, dryRun: true })).toEqual({
      kind: "planned",
      plan,
    });
    expect(invalidatedReads(queryClient)).toEqual([]);
    expect(await request.mock.calls[0]?.[0].json()).toEqual({ input, dryRun: true });
    expect(await run(queryClient, options, { input, dryRun: false })).toEqual({
      kind: "changed",
      member: { userId: "u-m", roleName: "administrator" },
    });
    expect(new URL(request.mock.calls[1]?.[0].url ?? "").pathname).toBe(
      "/console/api/v1/commands/org_member.set_role",
    );
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "orgMemberList", "principalMe"]);
  });

  it.each([
    [refused({ code: "conflict", message: lastAdmin }), lastAdmin],
    [new Response(null, { status: 404 }), "Not found or not permitted."],
    [new Response(null, { status: 429 }), "Too many attempts. Wait before trying again."],
  ])("explains a refused change", async (response, message) => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(response);
    const failed = run(queryClient, setOrganizationRoleMutation(api, queryClient), {
      input,
      dryRun: true,
    });
    const error = await failed.catch((reason: unknown) => reason);
    expect(writeMessage(error)).toBe(message);
  });

  it("words a session refusal apart from a missing member", () => {
    expect(writeMessage(new ConsoleError(404, "x"))).toBe("Not found or not permitted.");
  });
});

describe("removing an organization member", () => {
  it("asks first, then sends the typed id with the question's identity", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request
      .mockResolvedValueOnce(refused({ confirmation: question }))
      .mockResolvedValueOnce(success(null));
    const options = removeOrganizationMemberMutation(api, queryClient);
    const target = { organization: "acme", user: "u-m" };
    expect(await run(queryClient, options, target)).toEqual({ kind: "confirm", question });
    expect(invalidatedReads(queryClient)).toEqual([]);
    const confirm = answer(question, " u-m ");
    expect(await run(queryClient, options, { ...target, confirm })).toEqual({ kind: "done" });
    expect(new URL(request.mock.calls[1]?.[0].url ?? "").pathname).toBe(
      "/console/api/v1/commands/org_member.remove",
    );
    expect(await request.mock.calls[1]?.[0].json()).toEqual({
      input: target,
      confirm: { subject: "u-m", identity: question.identity },
    });
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "orgMemberList", "principalMe"]);
  });

  it("reports a stale answer and rereads, and keeps the last administrator", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request
      .mockResolvedValueOnce(refused({ code: "confirmationStale", message: "changed" }))
      .mockResolvedValueOnce(refused({ code: "conflict", message: lastAdmin }));
    const options = removeOrganizationMemberMutation(api, queryClient);
    const request_ = { organization: "acme", user: "u-m", confirm: answer(question, "u-m") };
    expect(await run(queryClient, options, request_)).toEqual({ kind: "stale" });
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "orgMemberList", "principalMe"]);
    expect(await run(queryClient, options, request_)).toEqual({
      kind: "refused",
      message: lastAdmin,
    });
  });
});

describe("organization member screen", () => {
  function screen(ceiling: ReadonlySet<string>) {
    const { queryClient, api } = harness();
    return renderToStaticMarkup(
      <QueryClientProvider client={queryClient}>
        <OrganizationMemberDetail
          api={api}
          queryClient={queryClient}
          organization="acme"
          member={member}
          ceiling={ceiling}
        />
      </QueryClientProvider>,
    );
  }

  it("shows the member and role with nothing to apply yet", () => {
    const markup = screen(new Set(["administrator", "member"]));
    const shown = bare(markup);
    expect(shown).toContain("<code>u-m</code>");
    expect(shown).toContain('<span data-tone="neutral">member</span>');
    expect(shown).toContain('<option value="member" selected="">member</option>');
    expect(shown).toContain('<option value="administrator">administrator</option>');
    expect(shown).toContain(
      '<button type="submit" data-variant="secondary" disabled="">Review role change</button>',
    );
    expect(shown).toContain('data-variant="destructive-ghost">Remove</button>');
  });

  it("says when your organization roles assign none", () => {
    const markup = screen(new Set());
    expect(markup).toContain(
      '<option value="member" disabled="" selected="">member (above your role)</option>',
    );
    expect(markup).toContain("Your roles here let you assign none");
  });
});
