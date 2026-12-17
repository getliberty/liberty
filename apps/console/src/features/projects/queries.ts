import { executable } from "@/features/executable";
import { pagedList } from "@/features/paging";
import {
  datasetListInfiniteOptions,
  memberListInfiniteOptions,
  projectGetOptions,
  projectListInfiniteOptions,
  roleListOptions,
} from "@/generated/@tanstack/react-query.gen";
import type { Client } from "@/generated/client";
import type {
  DatasetList,
  DatasetListResponse,
  MemberList,
  MemberListResponse,
  ProjectList,
  ProjectListResponse,
} from "@/generated/types.gen";

export function projects(client: Client) {
  const paging = pagedList<ProjectListResponse, ProjectList>({}, (row) => row.id);
  return {
    ...executable(projectListInfiniteOptions({ client, ...paging.initialPageParam })),
    ...paging,
  };
}

export function project(client: Client, project: string) {
  return projectGetOptions({ client, body: { project } });
}

export function datasets(client: Client, project: string) {
  const paging = pagedList<DatasetListResponse, DatasetList>({ project }, (row) => row.name);
  return {
    ...executable(datasetListInfiniteOptions({ client, ...paging.initialPageParam })),
    ...paging,
  };
}

export function members(client: Client, project: string) {
  const paging = pagedList<MemberListResponse, MemberList>({ project }, (row) => row.userId);
  return {
    ...executable(memberListInfiniteOptions({ client, ...paging.initialPageParam })),
    ...paging,
  };
}

export function roles(client: Client, project: string) {
  return roleListOptions({ client, body: { project } });
}
