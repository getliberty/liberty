// @vitest-environment happy-dom
import { act } from "react";
import { expect, it } from "vitest";
import { click, openConsole, settle, typeInto } from "./console-dom";
import { projectStanding, refused, success } from "./query-harness";

const reads: Record<string, unknown> = {
  "project.get": {
    id: "p1",
    displayName: "Blog",
    organizationId: "acme",
    contentMcpPolicy: "drafts",
    createdAt: "",
  },
  "principal.me": projectStanding(["token.list"], ["token.create"]),
  "role.list": [{ name: "viewer", title: "Viewer", appliesToRobots: true }],
  "token.list": [
    {
      id: "r0123",
      project: "p1",
      label: "Deploy preview",
      roles: ["viewer"],
      createdAt: "2026-12-17T10:00:00Z",
      expiresAt: null,
      lastUsedAt: null,
    },
  ],
};
const commandOf = (request: Request) => request.url.split("/").at(-1) ?? "";
const button = (name: string) =>
  [...document.querySelectorAll("button")].find((found) => found.textContent === name);
const page = () => document.body.textContent;

/** The token list, with a view of its own state open: a half-filled form. */
async function openTokens() {
  const failing = new Map<string, number>();
  const { router } = await openConsole("projects/p1/tokens", async (request) => {
    const command = commandOf(request);
    const status = failing.get(command);
    return status ? refused({}, status) : success(reads[command] ?? []);
  });
  const { queryClient } = router.options.context;
  await settle(() => expect(page()).toContain("Deploy preview"));
  await click(button("New API token"));
  const label = document.querySelector<HTMLInputElement>('input[name="label"], form input');
  if (!label) throw new Error("No label to fill in");
  await typeInto(label, "Unsaved");
  return { failing, label, refetch: () => act(() => queryClient.invalidateQueries()) };
}

it("keeps a view and what it holds when a background refresh fails, and offers a retry", async () => {
  const { failing, label, refetch } = await openTokens();
  failing.set("token.list", 503).set("role.list", 503);
  await refetch();
  await settle(() => expect(page()).toContain("Couldn’t refresh"));
  expect(page()).toContain("Deploy preview");
  expect(label.isConnected).toBe(true);
  expect(label.value).toBe("Unsaved");

  failing.clear();
  await click(button("Try again"));
  await settle(() => expect(page()).not.toContain("Couldn’t refresh"));
  expect(label.isConnected).toBe(true);
});

it("leaves a project that no longer exists", async () => {
  const { failing, refetch } = await openTokens();
  failing.set("project.get", 404);
  await refetch();
  await settle(() => expect(page()).toContain("Page unavailable"));
});
