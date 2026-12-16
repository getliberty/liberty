import type { NavigateOptions } from "@tanstack/react-router";
import type { LucideIcon } from "lucide-react";
import { Building, Database, FolderClosed, LogOut, Monitor, Moon, Sun } from "lucide-react";
import type { ThemePreference, ThemeSnapshot } from "@/app/theme/preference";
import { datasetAnchor } from "@/features/datasets/anchor";
import type { DatasetListed, OrgSummary, ProjectSummary } from "@/generated/types.gen";
import type { FileRouteTypes } from "@/routeTree.gen";
import {
  directorySections,
  organizationSections,
  projectSections,
  type Section,
} from "../shell/sections";
import { type Searchable, words } from "./fuzzy";

/** What an entry is, shown beside it so a match explains itself. */
export type EntryKind = "page" | "section" | "project" | "dataset" | "organization" | "action";

/** Choosing an entry either opens a route or runs an action of the shell. */
export type EntryTarget =
  { kind: "navigate"; to: NavigateOptions } | { kind: "run"; run: () => void };

export type PaletteEntry = Searchable & {
  key: string;
  label: string;
  /** Where the entry lives, such as the project a section belongs to. */
  detail?: string;
  kind: EntryKind;
  icon: LucideIcon;
  target: EntryTarget;
};

/** Where a section opens: the directory itself, or inside one project or organization. */
export type SectionPlace =
  | { kind: "directory" }
  | { kind: "project"; projectId: string }
  | { kind: "organization"; orgId: string };

/**
 * Which sections the palette offers. Every section by default; role awareness passes the same
 * rule the sidebar uses, so the palette never offers a place the sidebar hides.
 */
export type SectionFilter = (
  section: Section<FileRouteTypes["to"]>,
  place: SectionPlace,
) => boolean;

export const everySection: SectionFilter = () => true;

/** What the palette knows: the current place, and what the shell's queries have loaded. */
export type PaletteSources = {
  project?: { id: string; name: string };
  organization?: { id: string; name: string };
  projects: readonly ProjectSummary[];
  organizations: readonly OrgSummary[];
  /** The current project's datasets. */
  datasets: readonly DatasetListed[];
  theme: Pick<ThemeSnapshot, "preference" | "theme">;
};

export type PaletteActions = {
  chooseTheme: (preference: ThemePreference) => void;
  signOut: () => void;
};

function sectionEntries(sources: PaletteSources, include: SectionFilter): PaletteEntry[] {
  const entries: PaletteEntry[] = [];
  const { project, organization } = sources;
  if (project) {
    const place = { kind: "project", projectId: project.id } as const;
    for (const section of projectSections) {
      if (!include(section, place)) continue;
      entries.push({
        key: `section:${section.routeId}`,
        label: section.label,
        detail: project.name,
        kind: "section",
        icon: section.icon,
        search: words(section.label, `${project.name} ${section.label}`),
        target: { kind: "navigate", to: { to: section.to, params: { projectId: project.id } } },
      });
    }
  }
  if (organization) {
    const place = { kind: "organization", orgId: organization.id } as const;
    for (const section of organizationSections.slice(1)) {
      if (!include(section, place)) continue;
      entries.push({
        key: `section:${section.routeId}`,
        label: section.label,
        detail: organization.name,
        kind: "section",
        icon: section.icon,
        search: words(section.label, `${organization.name} ${section.label}`),
        target: { kind: "navigate", to: { to: section.to, params: { orgId: organization.id } } },
      });
    }
  }
  for (const section of directorySections) {
    if (!include(section, { kind: "directory" })) continue;
    entries.push({
      key: `page:${section.routeId}`,
      label: section.label,
      kind: "page",
      icon: section.icon,
      search: words(section.label),
      target: { kind: "navigate", to: { to: section.to } },
    });
  }
  return entries;
}

function placeEntries(sources: PaletteSources): PaletteEntry[] {
  const projects = sources.projects.map(
    (listed): PaletteEntry => ({
      key: `project:${listed.id}`,
      label: listed.displayName || listed.id,
      detail: listed.id,
      kind: "project",
      icon: FolderClosed,
      search: words(listed.displayName, listed.id),
      target: {
        kind: "navigate",
        to: { to: "/projects/$projectId", params: { projectId: listed.id } },
      },
    }),
  );
  const { project } = sources;
  const datasets = project
    ? sources.datasets.map(
        (dataset): PaletteEntry => ({
          key: `dataset:${dataset.name}`,
          label: dataset.name,
          detail: project.name,
          kind: "dataset",
          icon: Database,
          search: words(dataset.name, `${project.name} ${dataset.name}`),
          target: {
            kind: "navigate",
            to: {
              to: "/projects/$projectId/datasets",
              params: { projectId: project.id },
              hash: datasetAnchor(dataset.name),
            },
          },
        }),
      )
    : [];
  const organizations = sources.organizations.map(
    (listed): PaletteEntry => ({
      key: `organization:${listed.id}`,
      label: listed.name || listed.id,
      detail: listed.id,
      kind: "organization",
      icon: Building,
      search: words(listed.name, listed.id, listed.slug ?? undefined),
      target: {
        kind: "navigate",
        to: { to: "/organizations/$orgId", params: { orgId: listed.id } },
      },
    }),
  );
  return [...datasets, ...projects, ...organizations];
}

function actionEntries(sources: PaletteSources, actions: PaletteActions): PaletteEntry[] {
  const action = (key: string, label: string, icon: LucideIcon, run: () => void): PaletteEntry => ({
    key: `action:${key}`,
    label,
    kind: "action",
    icon,
    search: words(label),
    target: { kind: "run", run },
  });
  const { preference, theme } = sources.theme;
  const other = theme === "dark" ? "light" : "dark";
  const entries = [
    action(`theme-${other}`, `Switch to ${other} theme`, other === "dark" ? Moon : Sun, () =>
      actions.chooseTheme(other),
    ),
  ];
  if (preference !== "system") {
    entries.push(
      action("theme-system", "Follow the system theme", Monitor, () =>
        actions.chooseTheme("system"),
      ),
    );
  }
  entries.push(action("sign-out", "Sign out", LogOut, actions.signOut));
  return entries;
}

/**
 * Every entry in the order the palette lists them before you type: the current project's and
 * organization's sections, the directories, then datasets, projects and organizations, then
 * actions. O(sections + loaded rows).
 */
export function paletteEntries(
  sources: PaletteSources,
  actions: PaletteActions,
  include: SectionFilter = everySection,
): PaletteEntry[] {
  return [
    ...sectionEntries(sources, include),
    ...placeEntries(sources),
    ...actionEntries(sources, actions),
  ];
}
