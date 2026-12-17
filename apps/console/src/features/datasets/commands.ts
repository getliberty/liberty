import type { QueryClient, UseMutationOptions } from "@tanstack/react-query";
import { type Confirmed, confirmedMutation } from "@/features/confirm/confirm";
import { changes, type Planned, type ReviewRequest, reviewedMutation } from "@/features/writes";
import type { Client } from "@/generated/client";
import {
  datasetCreate,
  datasetDelete,
  datasetEdit,
  datasetFork,
  datasetMirrorPromote,
} from "@/generated/sdk.gen";
import type {
  DatasetCreate,
  DatasetEdit,
  DatasetEdited,
  DatasetFork,
  DatasetForked,
  DatasetSummary,
} from "@/generated/types.gen";

export type CreateOutcome = Planned | { kind: "created"; dataset: DatasetSummary };
export type EditOutcome = Planned | { kind: "edited"; dataset: DatasetEdited };
export type ForkOutcome = Planned | { kind: "forked"; dataset: DatasetForked };
export type DeleteRequest = Confirmed & { project: string; dataset: string };
export type PromoteMirrorRequest = Confirmed & {
  project: string;
  dataset: string;
  force?: boolean;
};

export function createDataset(
  client: Client,
  queryClient: QueryClient,
): UseMutationOptions<CreateOutcome, Error, ReviewRequest<DatasetCreate>> {
  return reviewedMutation(
    queryClient,
    changes.datasets,
    async (body) => (await datasetCreate({ client, body, throwOnError: true })).data,
    (dataset): CreateOutcome => ({ kind: "created", dataset }),
  );
}

export function editDataset(
  client: Client,
  queryClient: QueryClient,
): UseMutationOptions<EditOutcome, Error, ReviewRequest<DatasetEdit>> {
  return reviewedMutation(
    queryClient,
    changes.datasets,
    async (body) => (await datasetEdit({ client, body, throwOnError: true })).data,
    (dataset): EditOutcome => ({ kind: "edited", dataset }),
  );
}

export function forkDataset(
  client: Client,
  queryClient: QueryClient,
): UseMutationOptions<ForkOutcome, Error, ReviewRequest<DatasetFork>> {
  return reviewedMutation(
    queryClient,
    changes.datasets,
    async (body) => (await datasetFork({ client, body, throwOnError: true })).data,
    (dataset): ForkOutcome => ({ kind: "forked", dataset }),
  );
}

export function deleteDataset(client: Client, queryClient: QueryClient) {
  return confirmedMutation<DeleteRequest>(queryClient, changes.datasets, ({ confirm, ...input }) =>
    datasetDelete({ client, body: { input, ...(confirm && { confirm }) }, throwOnError: true }),
  );
}

export function promoteMirror(client: Client, queryClient: QueryClient) {
  return confirmedMutation<PromoteMirrorRequest>(
    queryClient,
    changes.datasets,
    ({ confirm, ...input }) =>
      datasetMirrorPromote({
        client,
        body: { input, ...(confirm && { confirm }) },
        throwOnError: true,
      }),
  );
}
