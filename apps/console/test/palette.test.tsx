// @vitest-environment happy-dom
import { expect, it, vi } from "vitest";
import { openConsole as open, press, settle, typeInto } from "./console-dom";
import { projectStanding, success } from "./query-harness";

const blog = {
  id: "p1",
  displayName: "Blog",
  organizationId: "acme",
  contentMcpPolicy: "drafts",
};
const answers: Record<string, unknown> = {
  "principal.me": projectStanding(["project.overview", "dataset.list", "member.list"]),
  "project.list": [
    blog,
    { id: "p2", displayName: "Docs", organizationId: "acme", contentMcpPolicy: "drafts" },
  ],
  "project.get": { ...blog, createdAt: "2026-12-01T00:00:00Z" },
  "project.overview": { contentMcpPolicy: "drafts" },
  "org.list": [{ id: "acme", name: "Acme", slug: null }],
  "dataset.list": [{ name: "production", aclMode: "public" }],
};

function answer(request: Request) {
  const command = request.url.split("/").at(-1) ?? "";
  return success(answers[command] ?? []);
}

const openConsole = (path: string) => open(path, async (request) => answer(request));

/** ⌘K, then wait for the palette's lazily loaded search and its highlighted first entry. */
async function openPalette(modifiers: KeyboardEventInit = { metaKey: true }) {
  await press("k", modifiers);
  // The first open also transforms the palette's module, which takes a moment under load.
  await settle(() => expect(palette()?.querySelector("[data-highlighted]")).not.toBeNull());
}

async function type(text: string) {
  const input = palette()?.querySelector<HTMLInputElement>('[role="combobox"]');
  if (!input) throw new Error("The palette has no search input");
  await typeInto(input, text);
}

const palette = () => document.querySelector<HTMLElement>('[role="dialog"]');
const options = () =>
  [...(palette()?.querySelectorAll('[role="option"]') ?? [])].map((option) => option.textContent);

it("opens on ⌘K with the search focused and the current project's sections listed", async () => {
  await openConsole("projects/p1");
  expect(palette()).toBeNull();
  await openPalette();
  const input = document.activeElement;
  expect(input?.getAttribute("role")).toBe("combobox");
  // The listbox is the input's popup, and the highlighted option its active descendant.
  const listbox = palette()?.querySelector('[role="listbox"]');
  const highlighted = palette()?.querySelector('[role="option"][data-highlighted]');
  expect(input?.getAttribute("aria-controls")).toBe(listbox?.id);
  expect(input?.getAttribute("aria-activedescendant")).toBe(highlighted?.id);
  expect(options()[0]).toContain("Overview");
  // The overview does not list datasets, so the palette reads them once it opens.
  await vi.waitFor(() => expect(options().some((text) => text?.includes("production"))).toBe(true));
});

it("does not fetch or offer datasets without dataset access", async () => {
  const { request } = await open("projects/p1", async (req) =>
    req.url.endsWith("principal.me") ? success(projectStanding(["project.overview"])) : answer(req),
  );
  await openPalette();
  expect(options()[0]).toContain("Overview");
  expect(options().some((text) => text?.includes("Datasets"))).toBe(false);
  expect(request.mock.calls.some(([req]) => req.url.endsWith("dataset.list"))).toBe(false);
});

it("filters as you type and opens the highlighted entry on Enter", async () => {
  const { router } = await openConsole("projects/p1");
  await openPalette({ ctrlKey: true });
  await type("mmbr");
  expect(options()[0]).toContain("Members");
  expect(options().some((text) => text?.includes("Docs"))).toBe(false);
  await press("Enter");
  await vi.waitFor(() =>
    expect(router.state.location.pathname).toBe(`${import.meta.env.BASE_URL}projects/p1/members`),
  );
  await vi.waitFor(() => expect(palette()).toBeNull());
});

it("moves the highlight with the arrow keys", async () => {
  const { router } = await openConsole("projects/p1");
  await openPalette();
  expect(palette()?.querySelector("[data-highlighted]")?.textContent).toContain("Overview");
  await press("ArrowDown");
  const highlighted = palette()?.querySelector("[data-highlighted]")?.textContent;
  expect(highlighted).toContain("Datasets");
  await press("Enter");
  await vi.waitFor(() =>
    expect(router.state.location.pathname).toBe(`${import.meta.env.BASE_URL}projects/p1/datasets`),
  );
});

it("closes on Escape and runs an action such as signing out", async () => {
  const { signOut } = await openConsole("projects/p1");
  await openPalette();
  await press("Escape");
  await vi.waitFor(() => expect(palette()).toBeNull());
  await openPalette();
  await type("sign out");
  await press("Enter");
  expect(signOut).toHaveBeenCalledOnce();
});

it("leaves shortcuts with the active modal and ignores auto-repeat", async () => {
  await openConsole("projects/p1");
  await press("k", { ctrlKey: true, repeat: true });
  expect(palette()).toBeNull();
  const confirm = document.createElement("div");
  confirm.setAttribute("role", "alertdialog");
  document.body.append(confirm);
  await press("k", { metaKey: true });
  expect(palette()).toBeNull();
  confirm.remove();
  await openPalette();
});
