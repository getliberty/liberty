import { instanceMetricsOptions } from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";

/** Live server, host, pool, real-time, cache, and queue telemetry for instance admins. */
export function runtimeMetrics(api: Client) {
  return instanceMetricsOptions({ client: api, body: {} });
}
