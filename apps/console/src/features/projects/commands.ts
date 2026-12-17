import type { QueryClient, UseMutationOptions } from "@tanstack/react-query";
import { type Confirmed, confirmedMutation } from "@/features/confirm/confirm";
import {
  changes,
  invalidateAfterWrite,
  type Planned,
  type ReviewRequest,
  reviewedMutation,
} from "@/features/writes";
import type { Client } from "@/generated/client";
import {
  projectContentPolicySet,
  projectCreate,
  projectDelete,
  projectUpdate,
} from "@/generated/sdk.gen";
import type {
  ProjectContentMcpPolicy,
  ProjectCreate,
  ProjectCreated,
  ProjectDelete,
  ProjectSummary,
  ProjectUpdate,
} from "@/generated/types.gen";

export type CreateProjectOutcome = Planned | { kind: "created"; project: ProjectCreated };
export type UpdateProjectOutcome = Planned | { kind: "updated"; project: ProjectSummary };
export type DeleteProjectRequest = Confirmed & ProjectDelete;

export function createProject(
  client: Client,
  queryClient: QueryClient,
): UseMutationOptions<CreateProjectOutcome, Error, ReviewRequest<ProjectCreate>> {
  return reviewedMutation(
    queryClient,
    changes.projects,
    async (body) => (await projectCreate({ client, body, throwOnError: true })).data,
    (project): CreateProjectOutcome => ({ kind: "created", project }),
  );
}

export function updateProject(
  client: Client,
  queryClient: QueryClient,
): UseMutationOptions<UpdateProjectOutcome, Error, ReviewRequest<ProjectUpdate>> {
  return reviewedMutation(
    queryClient,
    changes.projects,
    async (body) => (await projectUpdate({ client, body, throwOnError: true })).data,
    (project): UpdateProjectOutcome => ({ kind: "updated", project }),
  );
}

export function deleteProject(client: Client, queryClient: QueryClient) {
  return confirmedMutation<DeleteProjectRequest>(
    queryClient,
    changes.projects,
    ({ confirm, ...input }) =>
      projectDelete({ client, body: { input, ...(confirm && { confirm }) }, throwOnError: true }),
  );
}

export function setProjectContentPolicy(
  client: Client,
  queryClient: QueryClient,
): UseMutationOptions<ProjectSummary, Error, { project: string; policy: ProjectContentMcpPolicy }> {
  return {
    mutationFn: async (input) => {
      const answer = (
        await projectContentPolicySet({
          client,
          body: { input, dryRun: false },
          throwOnError: true,
        })
      ).data;
      if ("plan" in answer) throw new Error("Unexpected dry-run plan for content policy update.");
      await invalidateAfterWrite(queryClient, changes.projectPolicy);
      return answer.result;
    },
  };
}
