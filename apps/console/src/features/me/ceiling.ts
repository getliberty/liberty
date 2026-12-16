import type { PrincipalStanding } from "@/generated/types.gen";

/**
 * The roles your own roles let you assign at one project or organization, as the server works
 * them out with the rule every role change applies. A hint: the server checks each change again.
 */
export type Ceiling = ReadonlySet<string>;

export function projectCeiling(standing: PrincipalStanding, project: string): Ceiling {
  const held = standing.projects.find((member) => member.project === project);
  return new Set(held?.assignableRoles);
}

export function organizationCeiling(standing: PrincipalStanding, organization: string): Ceiling {
  const held = standing.organizations.find((member) => member.organization === organization);
  return new Set(held?.assignableRoles);
}
