import type { PrincipalRequiredRole, PrincipalStanding } from "@/generated/types.gen";
import type { CommandName } from "./commands";

/**
 * Whether the signed-in principal may run a console read or write, from `principal.me`. A hint
 * like the role ceiling: the server works it out with the check every call applies and checks
 * each call again, so the console keeps no copy of the role table.
 */
export type ReadAccess =
  /** `principal.me` has not answered, or does not know the command: the server decides. */
  | { kind: "unknown" }
  | { kind: "allowed" }
  /** A built-in role would let it: show the place, closed, and name the role. */
  | { kind: "needs-role"; role: PrincipalRequiredRole }
  /** No role lets anyone (instance administration only): hide the place. */
  | { kind: "never" };

/** Where a command runs: a project (with its organization, once known) or an organization. */
export type ReadTarget =
  { project: string; organization: string | undefined } | { organization: string };

type AccessKind = "read" | "write";

/** The commands of `kind` your standing lets you run at `target`; undefined when it cannot tell. */
function allowedCommands(standing: PrincipalStanding, target: ReadTarget, kind: AccessKind) {
  const organization = standing.organizations.find(
    (member) => member.organization === target.organization,
  );
  if (!("project" in target)) {
    return (kind === "read" ? organization?.reads : organization?.writes) ?? [];
  }
  const direct = standing.projects.find((member) => member.project === target.project);
  if (direct) return kind === "read" ? direct.reads : direct.writes;
  // Without a direct membership only organization roles count, once the organization is known.
  if (target.organization === undefined) return undefined;
  return (kind === "read" ? organization?.projectReads : organization?.projectWrites) ?? [];
}

function commandAccess(
  standing: PrincipalStanding | undefined,
  target: ReadTarget,
  command: CommandName,
  kind: AccessKind,
): ReadAccess {
  if (!standing) return { kind: "unknown" };
  const table = kind === "read" ? standing.readRequirements : standing.writeRequirements;
  const requirement = table.find((entry) => entry.command === command);
  const allowed = allowedCommands(standing, target, kind);
  if (!requirement || !allowed) return { kind: "unknown" };
  if (allowed.includes(command)) return { kind: "allowed" };
  return requirement.needs ? { kind: "needs-role", role: requirement.needs } : { kind: "never" };
}

export function readAccess(
  standing: PrincipalStanding | undefined,
  target: ReadTarget,
  read: CommandName,
): ReadAccess {
  return commandAccess(standing, target, read, "read");
}

export function writeAccess(
  standing: PrincipalStanding | undefined,
  target: ReadTarget,
  write: CommandName,
): ReadAccess {
  return commandAccess(standing, target, write, "write");
}

/** Show write controls only for explicit grants, including during initial load. */
export function canWrite(
  standing: PrincipalStanding | undefined,
  target: ReadTarget,
  write: CommandName,
): boolean {
  return writeAccess(standing, target, write).kind === "allowed";
}

/** Organizations where the caller's standing permits `command` (e.g. `project.create`). */
export function organizationsAllowing(
  standing: PrincipalStanding | undefined,
  command: CommandName,
): string[] {
  if (!standing) return [];
  return standing.organizations
    .filter((org) => org.writes.includes(command))
    .map((org) => org.organization);
}

/** "developer", "organization administrator". */
export function roleName({ level, role }: PrincipalRequiredRole) {
  return level === "organization" ? `organization ${role}` : role;
}

/** "Needs the developer role", "Needs the organization administrator role". */
export function roleNeeded(role: PrincipalRequiredRole) {
  return `Needs the ${roleName(role)} role`;
}
