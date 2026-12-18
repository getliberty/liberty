import { describe, expect, it, vi } from "vitest";
import { paletteEntries, type SectionFilter } from "@/app/palette/entries";
import { fuzzyScore, rank } from "@/app/palette/fuzzy";
import { isPaletteShortcut, shortcutLabel } from "@/app/palette/shortcut";

describe("fuzzy matching", () => {
  it("needs the query's characters in order", () => {
    expect(fuzzyScore("mbr", "members")).toBeDefined();
    expect(fuzzyScore("rbm", "members")).toBeUndefined();
    expect(fuzzyScore("", "anything")).toBe(0);
  });

  it("prefers word starts and runs over scattered letters", () => {
    const prefix = fuzzyScore("tok", "api tokens") ?? -Infinity;
    const scattered = fuzzyScore("tok", "the old key") ?? -Infinity;
    expect(prefix).toBeGreaterThan(scattered);
    // The shortest window wins: "mem" scores as the start of "members", not "my ... e ... m".
    expect(fuzzyScore("mem", "my members")).toBe(fuzzyScore("mem", "x members"));
  });

  it("ranks label matches first and keeps the given order on ties", () => {
    const items = [
      { name: "a", search: ["webhooks"] },
      { name: "b", search: ["members", "blog members"] },
      { name: "c", search: ["blog", "p1"] },
      { name: "d", search: ["members", "docs members"] },
    ];
    expect(rank(items, "mem").map((item) => item.name)).toEqual(["b", "d"]);
    expect(rank(items, "  ").map((item) => item.name)).toEqual(["a", "b", "c", "d"]);
    expect(rank(items, "BLOG").map((item) => item.name)).toEqual(["c", "b"]);
  });
});

describe("shortcut", () => {
  const key = (init: Partial<KeyboardEvent>) => ({
    key: "k",
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    ...init,
  });

  it("opens on ⌘K or Ctrl+K and nothing else", () => {
    expect(isPaletteShortcut(key({ metaKey: true }))).toBe(true);
    expect(isPaletteShortcut(key({ ctrlKey: true, key: "K" }))).toBe(true);
    expect(isPaletteShortcut(key({}))).toBe(false);
    expect(isPaletteShortcut(key({ metaKey: true, shiftKey: true }))).toBe(false);
    expect(isPaletteShortcut(key({ ctrlKey: true, key: "j" }))).toBe(false);
  });

  it("prints the key the platform's keyboard shows", () => {
    expect(shortcutLabel("MacIntel")).toBe("⌘K");
    expect(shortcutLabel("Linux x86_64")).toBe("Ctrl K");
  });
});

describe("entries", () => {
  const sources = {
    project: { id: "p1", name: "Blog" },
    organization: { id: "acme", name: "Acme" },
    projects: [
      { id: "p1", displayName: "Blog", organizationId: "acme", contentMcpPolicy: "drafts" },
    ],
    organizations: [{ id: "acme", name: "Acme", slug: null }],
    datasets: [{ name: "production", aclMode: "public" }],
    theme: { preference: "dark", theme: "dark" },
  } as const;
  const actions = { chooseTheme: vi.fn(), signOut: vi.fn() };

  it("lists the current place's sections, the directories, rows and actions in that order", () => {
    const kinds = paletteEntries(sources, actions).map((entry) => entry.kind);
    expect(kinds.indexOf("section")).toBe(0);
    expect(kinds.indexOf("page")).toBeGreaterThan(kinds.lastIndexOf("section"));
    expect(kinds.indexOf("dataset")).toBeGreaterThan(kinds.lastIndexOf("page"));
    expect(kinds.at(-1)).toBe("action");
  });

  it("offers only the sections the filter lets through", () => {
    const include: SectionFilter = (section, place) =>
      place.kind !== "project" || section.label !== "API tokens";
    const labels = paletteEntries(sources, actions, include).map((entry) => entry.label);
    expect(labels).toContain("Members");
    expect(labels).not.toContain("API tokens");
  });

  it("opens a dataset at its row and switches the theme away from the current one", () => {
    const entries = paletteEntries(sources, actions);
    const dataset = entries.find((entry) => entry.kind === "dataset");
    expect(dataset?.target).toEqual({
      kind: "navigate",
      to: {
        to: "/projects/$projectId/datasets",
        params: { projectId: "p1" },
        hash: "dataset-production",
      },
    });
    const labels = entries.filter((entry) => entry.kind === "action").map((entry) => entry.label);
    expect(labels).toEqual(["Switch to light theme", "Follow the system theme", "Sign out"]);
    const light = entries.find((entry) => entry.label === "Switch to light theme")?.target;
    if (light?.kind === "run") light.run();
    expect(actions.chooseTheme).toHaveBeenCalledWith("light");
  });
});
