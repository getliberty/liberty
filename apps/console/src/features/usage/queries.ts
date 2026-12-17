import { useQuery } from "@tanstack/react-query";
import { historyOptions, historyState } from "@/features/metrics/retained";
import { projectUsageOptions } from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";
import type { ProjectUsageData } from "@/generated/types.gen";

export type UsageInput = ProjectUsageData["body"];
export type UsageMetric = UsageInput["metric"];

export function useUsage(api: Client, body: UsageInput, enabled = true) {
  const query = useQuery({
    ...projectUsageOptions({ client: api, body }),
    ...historyOptions,
    enabled,
  });
  return { view: historyState(query), fetching: query.isFetching, refresh: query.refetch };
}
