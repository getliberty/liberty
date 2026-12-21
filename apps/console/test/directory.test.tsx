// @vitest-environment happy-dom
import { expect, it } from "vitest";
import { listPage } from "@/features/paging";
import { click, openConsole, settle, typeInto } from "./console-dom";
import { success } from "./query-harness";

it("keeps paging available when no loaded project matches and searches new pages too", async () => {
  const projects = Array.from({ length: listPage + 1 }, (_, i) => ({
    id: `project${i}`,
    displayName: `Project ${i}`,
    organizationId: i === listPage ? "north" : "west",
    contentMcpPolicy: "drafts",
  }));
  let calls = 0;
  await openConsole("projects", async (request) => {
    if (!request.url.endsWith("project.list")) return success([]);
    calls++;
    return success(calls === 1 ? projects : projects.slice(listPage));
  });
  const input = document.querySelector<HTMLInputElement>("main input[type=search]");
  if (!input) throw new Error("Missing project filter");
  await typeInto(input, "north");
  expect(document.querySelector("main table")).toBeNull();
  expect(calls).toBe(1);
  expect(document.querySelector("main img")?.getAttribute("src")).toContain("peak-empty.svg");
  expect(document.querySelector("main")?.textContent).toContain("No matches");
  await click(
    [...document.querySelectorAll("main button")].find((b) => b.textContent === "Load more"),
  );
  await settle(() => expect(document.querySelector("main tbody")?.textContent).toContain("north"));
  expect(document.querySelectorAll("main tbody tr")).toHaveLength(1);
  await typeInto(input, "unmatched");
  await click(
    [...document.querySelectorAll("main button")].find((b) => b.textContent === "Clear filter"),
  );
  expect(input.value).toBe("");
  expect(document.querySelectorAll("main tbody tr")).toHaveLength(projects.length);
  expect(calls).toBe(2);
});
