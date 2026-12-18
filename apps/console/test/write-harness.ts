import type { QueryClient } from "@tanstack/react-query";

/** Every read the console caches, so a test can see which ones a write invalidates. */
export const everyRead = [
  "projectGet",
  "orgGet",
  "orgMemberList",
  "principalMe",
  "datasetList",
  "corsList",
  "tokenList",
  "roleList",
  "memberList",
  "inviteList",
  "accessRequestList",
  "hookList",
  "hookMessages",
  "hookAttempts",
  "auditList",
] as const;

export function seedReads(queryClient: QueryClient) {
  for (const _id of everyRead) queryClient.setQueryData([{ _id, baseUrl: "x" }], { result: [] });
}

export function invalidatedReads(queryClient: QueryClient) {
  return queryClient
    .getQueryCache()
    .getAll()
    .filter((query) => query.state.isInvalidated)
    .map((query) => (query.queryKey[0] as { _id: string })._id)
    .sort();
}

/** The plan a dry run answers, for `command` on `target`. */
export function planOf(command: string, target: string, after: Record<string, unknown>) {
  return {
    actor: { kind: "user", id: "u1" },
    front_end: "console",
    request_id: "019b2e32-b800-7a1a-8c31-000000000003",
    organization: null,
    project: "p1",
    command,
    target,
    outcome: "applied",
    change: { before: null, after },
  };
}
