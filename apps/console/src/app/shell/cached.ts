import { useQuery } from "@tanstack/react-query";
import { useRouteContext } from "@tanstack/react-router";
import { organization } from "@/features/organizations/queries";
import { project } from "@/features/projects/queries";
import { useOrganizationNames } from "./organization-names";

/**
 * The shell names what the routes loaded: it reads the same cache entries and never fetches,
 * so the chrome adds no request and no error of its own. A failed read, such as a preload of an
 * organization you cannot see, stays with the route that asked for it: the chrome falls back to
 * the id instead of throwing that error into the whole page.
 */
export function useCachedNames(ids: { projectId?: string; orgId?: string }) {
  const { api } = useRouteContext({ from: "__root__" });
  const names = useOrganizationNames();
  const passive = { enabled: false, throwOnError: false } as const;
  const projectRead = useQuery({ ...project(api, ids.projectId ?? ""), ...passive });
  const organizationRead = useQuery({ ...organization(api, ids.orgId ?? ""), ...passive });
  const projectData = ids.projectId ? projectRead.data?.result : undefined;
  const organizationData = ids.orgId ? organizationRead.data?.result : undefined;
  return {
    project: projectData,
    projectName: ids.projectId && (projectData?.displayName || ids.projectId),
    organizationName: ids.orgId && (organizationData?.name || names?.get(ids.orgId) || ids.orgId),
  };
}
