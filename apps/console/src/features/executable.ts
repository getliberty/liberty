import { skipToken } from "@tanstack/react-query";

// TanStack allows skipToken in ordinary options, but Suspense needs a runnable query.
export function executable<F, T extends { queryKey: unknown }>(
  options: T & { queryFn?: F | typeof skipToken },
) {
  const { queryFn, ...rest } = options;
  if (!queryFn || queryFn === skipToken) throw new Error("Missing console query function");
  return { ...rest, queryFn };
}
