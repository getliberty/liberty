import type { LucideIcon } from "lucide-react";
import {
  Activity,
  Building,
  ChartNoAxesCombined,
  ContactRound,
  Database,
  Gauge,
  Globe,
  House,
  Inbox,
  KeyRound,
  LayoutGrid,
  Mail,
  SlidersHorizontal,
  Terminal,
  Users,
  Webhook,
} from "lucide-react";
import type { CommandName } from "@/features/me/commands";
import type { FileRouteTypes } from "@/routeTree.gen";

/** A place in the console: its route, its name and its icon. */
export type Section<To extends FileRouteTypes["to"] = FileRouteTypes["to"]> = {
  to: To;
  routeId: FileRouteTypes["id"];
  label: string;
  icon: LucideIcon;
  instanceOnly?: true;
};

/**
 * A place inside a project or an organization, with the console read it opens with, whose
 * access `principal.me` answers (`features/me/access.ts`).
 */
export type TenantSection<To extends FileRouteTypes["to"] = FileRouteTypes["to"]> = Section<To> & {
  read: CommandName;
};

/** A place inside a project. */
export type ProjectSection = TenantSection<
  Extract<FileRouteTypes["to"], `/projects/$projectId${string}`>
>;

/** A project's sections in reading order: the one home of their names. */
export const projectSections: readonly ProjectSection[] = [
  {
    to: "/projects/$projectId",
    routeId: "/projects/$projectId/",
    label: "Overview",
    icon: Gauge,
    read: "project.overview",
  },
  {
    to: "/projects/$projectId/datasets",
    routeId: "/projects/$projectId/datasets",
    label: "Datasets",
    icon: Database,
    read: "dataset.list",
  },
  {
    to: "/projects/$projectId/groq",
    routeId: "/projects/$projectId/groq",
    label: "GROQ",
    icon: Terminal,
    read: "groq.explain",
  },
  {
    to: "/projects/$projectId/usage",
    routeId: "/projects/$projectId/usage",
    label: "Usage",
    icon: ChartNoAxesCombined,
    read: "project.usage",
  },
  {
    to: "/projects/$projectId/members",
    routeId: "/projects/$projectId/members",
    label: "Members",
    icon: Users,
    read: "member.list",
  },
  {
    to: "/projects/$projectId/invitations",
    routeId: "/projects/$projectId/invitations",
    label: "Invitations",
    icon: Mail,
    read: "invite.list",
  },
  {
    to: "/projects/$projectId/access-requests",
    routeId: "/projects/$projectId/access-requests",
    label: "Access requests",
    icon: Inbox,
    read: "access_request.list",
  },
  {
    to: "/projects/$projectId/cors",
    routeId: "/projects/$projectId/cors",
    label: "CORS origins",
    icon: Globe,
    read: "cors.list",
  },
  {
    to: "/projects/$projectId/tokens",
    routeId: "/projects/$projectId/tokens",
    label: "API tokens",
    icon: KeyRound,
    read: "token.list",
  },
  {
    to: "/projects/$projectId/webhooks",
    routeId: "/projects/$projectId/webhooks",
    label: "Webhooks",
    icon: Webhook,
    read: "hook.list",
  },
  {
    to: "/projects/$projectId/mcp",
    routeId: "/projects/$projectId/mcp",
    label: "MCP settings",
    icon: SlidersHorizontal,
    read: "project.get",
  },
];

type OrganizationSection = TenantSection<
  Extract<FileRouteTypes["to"], `/organizations/$orgId${string}`>
>;

/** An organization's own page: the sidebar's organization entry. */
export const organizationOverview: OrganizationSection = {
  to: "/organizations/$orgId",
  routeId: "/organizations/$orgId/",
  label: "Overview",
  icon: Building,
  read: "org.get",
};

export const organizationSections: readonly OrganizationSection[] = [
  organizationOverview,
  {
    to: "/organizations/$orgId/members",
    routeId: "/organizations/$orgId/members",
    label: "Organization members",
    icon: Users,
    read: "org_member.list",
  },
];

/** The project section a route shows: a page that summarises another names it from here. */
export function projectSection(routeId: ProjectSection["routeId"]) {
  const section = projectSections.find((candidate) => candidate.routeId === routeId);
  if (!section) throw new Error(`No project section has the route ${routeId}`);
  return section;
}

/** The section a route shows, for the breadcrumb and the not-found view. */
export function sectionOf(routeId: string): TenantSection | undefined {
  return [...projectSections, ...organizationSections].find(
    (section) => section.routeId === routeId,
  );
}

/** The instance-wide directories, before any project or organization is open. */
export const directorySections: readonly Section<
  "/" | "/projects" | "/organizations" | "/users" | "/activity" | "/runtime"
>[] = [
  { to: "/", routeId: "/", label: "Home", icon: House },
  { to: "/projects", routeId: "/projects/", label: "Projects", icon: LayoutGrid },
  {
    to: "/organizations",
    routeId: "/organizations/",
    label: "Organizations",
    icon: Building,
  },
  { to: "/users", routeId: "/users", label: "Users", icon: ContactRound, instanceOnly: true },
  {
    instanceOnly: true,
    to: "/runtime",
    routeId: "/runtime",
    label: "Runtime",
    icon: Gauge,
  },
  {
    instanceOnly: true,
    to: "/activity",
    routeId: "/activity",
    label: "Management activity",
    icon: Activity,
  },
];
