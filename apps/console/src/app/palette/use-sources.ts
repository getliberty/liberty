import { useInfiniteQuery } from "@tanstack/react-query";
import { useParams, useRouteContext } from "@tanstack/react-router";
import { useMemo } from "react";
import { useCachedNames } from "@/app/shell/cached";
import { projectSection } from "@/app/shell/sections";
import { organizations } from "@/features/organizations/queries";
import { datasets, projects } from "@/features/projects/queries";
import { everySection, type PaletteSources, type SectionFilter } from "./entries";

/** Every row of an infinite list's loaded pages. */
function rows<T>(data: { pages: { result: T[] }[] } | undefined): readonly T[] {
  return data?.pages.flatMap((page) => page.result) ?? [];
}

/** The lists the palette reads, named as the person knows them. */
export type PaletteList = "projects" | "organizations" | "datasets";

/**
 * What the palette offers, from the queries the views already run with the same options, so an
 * open view's rows come from the cache. Each list's failure is reported, never dropped. The
 * sources keep their identity while nothing changes, so the ranking is not redone per render.
 */
export function usePaletteSources(include: SectionFilter = everySection) {
  const { api } = useRouteContext({ from: "__root__" });
  const { projectId, orgId } = useParams({ strict: false });
  const current = useCachedNames({ projectId });
  const organizationId = orgId ?? current.project?.organizationId;
  const { organizationName } = useCachedNames({ orgId: organizationId });
  const quiet = { throwOnError: false } as const;
  const listDatasets =
    projectId !== undefined &&
    include(projectSection("/projects/$projectId/datasets"), { kind: "project", projectId });
  const lists = {
    projects: useInfiniteQuery({ ...projects(api), ...quiet }),
    organizations: useInfiniteQuery({ ...organizations(api), ...quiet }),
    datasets: useInfiniteQuery({
      ...datasets(api, projectId ?? ""),
      enabled: listDatasets,
      ...quiet,
    }),
  };
  const projectRows = lists.projects.data;
  const organizationRows = lists.organizations.data;
  const datasetRows = listDatasets ? lists.datasets.data : undefined;
  const projectName = current.projectName;
  const sources = useMemo(
    (): Omit<PaletteSources, "theme"> => ({
      project: projectId ? { id: projectId, name: projectName || projectId } : undefined,
      organization: organizationId
        ? { id: organizationId, name: organizationName || organizationId }
        : undefined,
      projects: rows(projectRows),
      organizations: rows(organizationRows),
      datasets: projectId ? rows(datasetRows) : [],
    }),
    [
      projectId,
      projectName,
      organizationId,
      organizationName,
      projectRows,
      organizationRows,
      datasetRows,
    ],
  );
  const failed = (Object.keys(lists) as PaletteList[]).filter((list) => lists[list].isError);
  const loading = Object.values(lists).some((list) => list.isFetching);
  return { sources, failed, loading };
}
