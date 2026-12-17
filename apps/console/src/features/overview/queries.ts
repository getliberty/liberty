import { projectOverviewOptions } from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";
import type { ProjectOverviewResponse } from "@/generated/types.gen";

/** A project at a glance: each part only when your role may list it. */
export function overview(client: Client, project: string) {
  return projectOverviewOptions({ client, body: { project } });
}

export type Overview = ProjectOverviewResponse["result"];
export type DatasetActivity = NonNullable<Overview["datasets"]>[number];
export type Bounded = DatasetActivity["documents"];
