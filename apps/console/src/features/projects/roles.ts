import { type QueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { projectCeiling } from "@/features/me/ceiling";
import { me } from "@/features/me/queries";
import type { RoleLabel } from "@/features/me/role-options";
import type { Client } from "@/generated/client";
import { roles } from "./queries";

/** A project role's title, or its name when the project does not list it. */
export function roleTitle(roles: readonly RoleLabel[], name: string) {
  return roles.find((role) => role.name === name)?.title ?? name;
}

/**
 * What a view that assigns project roles loads besides its own list: the project's roles and your
 * own standing, which bounds the roles you may assign.
 */
export function fetchProjectRoles(queryClient: QueryClient, client: Client, project: string) {
  return [queryClient.fetchQuery(roles(client, project)), queryClient.fetchQuery(me(client))];
}

/** The project's roles and the ones your own roles let you assign there (its ceiling). */
export function useProjectRoles(client: Client, project: string) {
  const labels = useSuspenseQuery(roles(client, project));
  const standing = useSuspenseQuery(me(client));
  if (labels.error) throw labels.error;
  if (standing.error) throw standing.error;
  return { roles: labels.data.result, ceiling: projectCeiling(standing.data.result, project) };
}
