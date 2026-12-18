// @vitest-environment happy-dom
import { act } from "react";
import { expect, it } from "vitest";
import { choose, click, openConsole, settle, typeInto } from "./console-dom";
import { projectStanding, refused, success } from "./query-harness";

async function answer(request: Request) {
  if (request.url.endsWith("principal.me"))
    return success(projectStanding(["dataset.list"], ["dataset.create"], ["p1", "p2"]));
  if (request.url.endsWith("project.get")) {
    const { project } = await request.json();
    return success({
      id: project,
      displayName: "Blog",
      organizationId: "acme",
      contentMcpPolicy: "drafts",
      createdAt: "",
    });
  }
  return success([]);
}

const toggle = () =>
  document.querySelector<HTMLButtonElement>("main button[aria-controls][aria-expanded]");
const visibility = () => document.querySelector<HTMLSelectElement>("main form select");

it("keeps a hidden draft in one project and starts fresh in another", async () => {
  const { router } = await openConsole("projects/p1/datasets", answer);
  await settle(() => expect(toggle()?.getAttribute("aria-expanded")).toBe("false"));
  await click(toggle());
  expect(toggle()?.textContent).toBe("Hide form");
  const panel = document.getElementById(toggle()?.getAttribute("aria-controls") ?? "");
  expect(panel?.contains(visibility())).toBe(true);
  await choose(visibility(), "private");
  await click(toggle());
  expect(panel?.hidden).toBe(true);
  await click(toggle());
  expect(visibility()?.value).toBe("private");
  await act(() =>
    router.navigate({ to: "/projects/$projectId/datasets", params: { projectId: "p2" } }),
  );
  await settle(() => expect(toggle()?.getAttribute("aria-expanded")).toBe("false"));
  await click(toggle());
  expect(visibility()?.value).toBe("public");
});

it("keeps a pending form visible through a server refusal", async () => {
  const review = Promise.withResolvers<Response>();
  await openConsole("projects/p1/datasets", (request) =>
    request.url.endsWith("dataset.create") ? review.promise : answer(request),
  );
  await settle(() => expect(toggle()?.getAttribute("aria-expanded")).toBe("false"));
  await click(toggle());
  const name = document.querySelector("main form input");
  if (!(name instanceof HTMLInputElement)) throw new Error("Missing dataset name");
  await typeInto(name, "staging");
  await click(document.querySelector('main form button[type="submit"]'));
  await settle(() => expect(toggle()?.disabled).toBe(true));
  await click(toggle());
  review.resolve(refused({ code: "conflict", message: "Already exists" }));
  await settle(() =>
    expect(document.querySelector("main [role=alert]")?.textContent).toContain("Already exists"),
  );
  expect(toggle()?.getAttribute("aria-expanded")).toBe("true");
  expect(toggle()?.disabled).toBe(false);
});
