// @vitest-environment happy-dom
import { expect, it } from "vitest";
import { listPage } from "@/features/paging";
import { click, openConsole, settle } from "./console-dom";
import { success } from "./query-harness";

async function openOrganization(admin: boolean) {
  const org = { id: "acme", name: "Acme", slug: "acme-publishing" };
  const needs = { level: "organization", role: "administrator" };
  const visible = {
    id: "wiki",
    displayName: "Knowledge base",
    organizationId: org.id,
    contentMcpPolicy: "drafts",
  };
  const other = Array.from({ length: listPage }, (_, index) => ({
    ...visible,
    id: `blog${index}`,
    displayName: "Other organization",
    organizationId: "other",
  }));
  await openConsole("organizations/acme", async (req) => {
    if (req.url.endsWith("org.get")) return success(org);
    if (req.url.endsWith("principal.me"))
      return success({
        kind: "user",
        id: "alex",
        instanceAdmin: false,
        projects: [],
        organizations: [
          {
            organization: org.id,
            roles: [admin ? "administrator" : "member"],
            reads: admin ? ["org.get", "org_member.list"] : ["org.get"],
            writes: admin ? ["project.create", "org.update"] : [],
            assignableRoles: [],
            projectReads: [],
            projectWrites: [],
          },
        ],
        readRequirements: [{ command: "org_member.list", needs }],
        writeRequirements: ["project.create", "org.update", "org.delete"].map((command) => ({
          command,
          needs,
        })),
      });
    if (req.url.endsWith("project.list"))
      return success((await req.json()).after ? [visible] : [...other, visible]);
    return success([]);
  });
  const main = document.querySelector("main");
  await settle(() => expect(main?.textContent).toContain("Load more"));
  return main;
}

it("keeps projects scoped to this organization across pages and respects its access", async () => {
  const main = await openOrganization(false);
  expect(main?.textContent).toContain("acme-publishing");
  expect(main?.textContent).toContain("Needs the organization administrator role");
  expect(main?.textContent).not.toMatch(
    /New project|Organization settings|Knowledge base|Other organization/,
  );
  await click(
    [...document.querySelectorAll("main button")].find(
      (button) => button.textContent === "Load more",
    ),
  );
  await settle(() =>
    expect(main?.querySelector('a[href$="/projects/wiki"]')?.textContent).toContain(
      "Knowledge base",
    ),
  );
  expect(main?.textContent).not.toMatch(/Other organization|Load more/);
});

it("offers authorized actions on demand and fixes creation to this organization", async () => {
  const main = await openOrganization(true);
  expect(main?.querySelector('a[href$="/organizations/acme/members"]')).toBeTruthy();
  expect(main?.querySelector("details")?.open).toBe(false);
  expect(main?.querySelector('form[aria-label="Edit organization settings"]')).toBeTruthy();
  expect(main?.textContent).not.toContain("Delete organization");
  const create = 'form[aria-label="Create a project"]';
  expect(main?.querySelector(create)).toBeNull();
  await click(
    [...document.querySelectorAll("main button")].find(
      (button) => button.textContent === "New project",
    ),
  );
  expect(main?.querySelector(create)).toBeTruthy();
  expect(main?.querySelector(`${create} select`)).toBeNull();
});
