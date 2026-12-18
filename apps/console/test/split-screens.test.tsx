// @vitest-environment happy-dom
import { describe, expect, it } from "vitest";
import { listPage } from "@/features/paging";
import type { HookHook } from "@/generated/types.gen";
import { choose, click, openConsole, press, settle, setViewportWidth } from "./console-dom";
import { projectStanding, refused, success } from "./query-harness";

const standing = projectStanding(
  ["member.list", "token.list", "hook.list"],
  ["member.set_role", "member.remove", "token.delete", "hook.update", "hook.delete"],
);
const robot = (id: string, label: string) => ({
  id,
  project: "p1",
  label,
  roles: ["viewer"],
  createdAt: "2026-12-17T10:00:00Z",
  expiresAt: null,
  lastUsedAt: null,
});
const hook = (id: string, name: string): HookHook => ({
  id,
  project: "p1",
  name,
  description: null,
  dataset: "production",
  url: `https://hooks.example.com/${id}`,
  httpMethod: "POST",
  apiVersion: "v2021-03-25",
  rule: { on: ["create"], filter: null, projection: null },
  includeDrafts: false,
  includeAllVersions: false,
  headers: [],
  hasSecret: false,
  disabled: false,
  createdBy: "u1",
  createdAt: "2026-12-17T10:00:00Z",
  updatedAt: "2026-12-17T10:00:00Z",
});
const reads: Record<string, unknown> = {
  "project.get": {
    id: "p1",
    displayName: "Blog",
    organizationId: "acme",
    contentMcpPolicy: "drafts",
    createdAt: "",
  },
  "principal.me": standing,
  "role.list": [
    { name: "administrator", title: "Administrator", appliesToRobots: true },
    { name: "viewer", title: "Viewer", appliesToRobots: true },
  ],
  "member.list": [
    { userId: "u-ed", roleName: "administrator" },
    { userId: "u-flo", roleName: "viewer" },
    { userId: "u-gus", roleName: "viewer" },
  ],
  "token.list": [robot("r0123", "Deploy preview"), robot("r0456", "Nightly import")],
  "hook.list": [hook("h0123", "Rebuild site"), hook("h0456", "Notify search")],
  "dataset.list": [{ name: "production", aclMode: "public" }],
};
const deleteQuestion = {
  command: "token.delete",
  subject: "r0123",
  place: "p1",
  identity: "created:1734393600000000",
};

const commandOf = (request: Request) => request.url.split("/").at(-1) ?? "";

/** Reads answer from the fixtures; a token deletion asks for the typed id; other writes succeed. */
async function answer(request: Request) {
  const command = commandOf(request);
  if (command === "token.delete") return refused({ confirmation: deleteQuestion });
  if (command === "hook.update") return success(hook("h0123", "Rebuild site"));
  return success(reads[command] ?? []);
}

const listbox = () => document.querySelector<HTMLElement>('[role="listbox"]');
const detail = () => document.querySelector<HTMLElement>('[data-slot="split-detail"]');
const selectedOption = () => listbox()?.querySelector('[role="option"][aria-selected="true"]');
const button = (scope: ParentNode | null | undefined, name: string) =>
  [...(scope?.querySelectorAll("button") ?? [])].find((found) => found.textContent === name);

async function sent(request: { mock: { calls: [Request][] } }, command: string) {
  const call = request.mock.calls.find(([made]) => commandOf(made) === command);
  if (!call) throw new Error(`${command} was not sent`);
  return call[0].clone().json();
}

describe("a selection in the address", () => {
  it("opens the member it names, follows the arrow keys and survives a reload", async () => {
    const { router } = await openConsole("projects/p1/members?selected=u-flo", answer);
    await settle(() => expect(detail()?.getAttribute("aria-label")).toBe("u-flo"));
    expect(selectedOption()?.textContent).toContain("u-flo");
    expect(listbox()?.getAttribute("aria-activedescendant")).toBe(selectedOption()?.id);
    expect(detail()?.querySelector("select")?.value).toBe("viewer");
    expect(document.querySelector('[role="dialog"]')).toBeNull();

    listbox()?.focus();
    await press("ArrowDown");
    await settle(() => expect(router.state.location.search).toEqual({ selected: "u-gus" }));
    await press("Home");
    await settle(() => expect(router.state.location.search).toEqual({ selected: "u-ed" }));
    await press("End");
    await settle(() => expect(detail()?.getAttribute("aria-label")).toBe("u-gus"));
    await press("ArrowUp");
    await settle(() => expect(selectedOption()?.textContent).toContain("u-flo"));

    // A reload, or a shared link, reopens the same member.
    const link = router.state.location.href.slice(import.meta.env.BASE_URL.length);
    const reloaded = await openConsole(link, answer);
    await settle(() => expect(detail()?.getAttribute("aria-label")).toBe("u-flo"));
    expect(reloaded.router.state.location.search).toEqual({ selected: "u-flo" });
  });

  it("moves focus to the detail on Enter and clears the selection on Escape", async () => {
    const { router } = await openConsole("projects/p1/members", answer);
    await settle(() => expect(listbox()).not.toBeNull());
    expect(detail()).toBeNull();
    listbox()?.focus();
    await press("ArrowDown");
    await settle(() => expect(router.state.location.search).toEqual({ selected: "u-ed" }));
    await press("Enter");
    expect(document.activeElement).toBe(detail());
    listbox()?.focus();
    await press("Escape");
    await settle(() => expect(router.state.location.search).toEqual({}));
    expect(selectedOption()).toBeNull();
  });

  it("selects a member on click", async () => {
    const { router } = await openConsole("projects/p1/members", answer);
    await settle(() => expect(listbox()).not.toBeNull());
    await click(listbox()?.querySelectorAll('[role="option"]')[2]);
    await settle(() => expect(router.state.location.search).toEqual({ selected: "u-gus" }));
  });

  it("says when the selected id is not in the loaded pages", async () => {
    await openConsole("projects/p1/members?selected=u-zed", answer);
    await settle(() => expect(detail()?.textContent).toContain("not in the loaded pages"));
    expect(selectedOption()).toBeNull();
    expect(detail()?.textContent).toContain("It may have been deleted.");
  });

  it("loads more pages to find the selected id", async () => {
    // A full first page and its extra row say there is more; the second page holds u-zed.
    const first = Array.from({ length: listPage + 1 }, (_, index) => ({
      userId: `u-${String(index).padStart(3, "0")}`,
      roleName: "viewer",
    }));
    const pages = [first, [{ userId: "u-zed", roleName: "viewer" }]];
    const { request } = await openConsole("projects/p1/members?selected=u-zed", async (made) =>
      commandOf(made) === "member.list" ? success(pages.shift() ?? []) : answer(made),
    );
    await settle(() => expect(detail()?.textContent).toContain("Load more to look further."));
    await click(button(detail(), "Load more"));
    await settle(() => expect(detail()?.getAttribute("aria-label")).toBe("u-zed"));
    expect(selectedOption()?.textContent).toContain("u-zed");
    const lists = request.mock.calls.filter(([made]) => commandOf(made) === "member.list");
    expect(lists).toHaveLength(2);
  });
});

describe("detail actions", () => {
  it("reviews a member's role change from the detail", async () => {
    const { request } = await openConsole("projects/p1/members?selected=u-flo", answer);
    await settle(() => expect(button(detail(), "Remove")).toBeDefined());
    await choose(detail()?.querySelector("select"), "administrator");
    await click(button(detail(), "Review role change"));
    await settle(async () =>
      expect(await sent(request, "member.set_role")).toEqual({
        input: { project: "p1", user: "u-flo", role: "administrator" },
        dryRun: true,
      }),
    );
  });

  it("deletes a token after asking for its id", async () => {
    const { request } = await openConsole("projects/p1/tokens?selected=r0123", answer);
    await settle(() => expect(detail()?.getAttribute("aria-label")).toBe("Deploy preview"));
    await click(button(detail(), "Delete"));
    await settle(() => expect(document.body.textContent).toContain("Type r0123 to confirm"));
    expect(await sent(request, "token.delete")).toEqual({
      input: { project: "p1", robot: "r0123" },
    });
  });

  it("edits, disables and logs a webhook from its detail", async () => {
    const { request } = await openConsole("projects/p1/webhooks?selected=h0123", answer);
    await settle(() => expect(detail()?.getAttribute("aria-label")).toBe("Rebuild site"));
    await settle(() => expect(detail()?.textContent).toContain("Nothing has been delivered yet."));
    await click(button(detail(), "Disable"));
    await settle(async () =>
      expect(await sent(request, "hook.update")).toEqual({
        input: { project: "p1", hook: "h0123", disabled: true },
        dryRun: false,
      }),
    );
    await click(button(detail(), "Edit"));
    await settle(() =>
      expect(detail()?.querySelector('form[aria-label="Edit Rebuild site"]')).not.toBeNull(),
    );
  });
});

describe("narrow screens", () => {
  it("open the detail in a sheet, and closing it clears the selection", async () => {
    setViewportWidth(600);
    const { router } = await openConsole("projects/p1/tokens?selected=r0456", answer);
    const sheet = () => document.querySelector<HTMLElement>('[role="dialog"]');
    await settle(() => expect(sheet()?.textContent).toContain("Nightly import"));
    expect(sheet()?.contains(detail())).toBe(true);
    await click(sheet()?.querySelector('[aria-label="Close details"]'));
    await settle(() => expect(router.state.location.search).toEqual({}));

    await settle(() => expect(sheet()).toBeNull());
    listbox()?.focus();
    await press("End");
    await press("ArrowUp");
    expect(sheet()).toBeNull();
    expect(router.state.location.search).toEqual({});
    const active = listbox()?.getAttribute("aria-activedescendant");
    expect(document.getElementById(active ?? "")?.textContent).toContain("Deploy preview");
    await press("Enter");
    await settle(() => expect(sheet()?.textContent).toContain("Deploy preview"));
    expect(router.state.location.search).toEqual({ selected: "r0123" });
  });
});
