import type { QueryClient } from "@tanstack/react-query";
import { ArrowUpRight, GitFork, Pencil, Trash } from "lucide-react";
import { useId, useState } from "react";
import { useConfirmedAction } from "@/features/confirm/confirmed-action";
import type { Client } from "@/generated/client";
import type { DatasetListed } from "@/generated/types.gen";
import { Button } from "@/ui/button";
import { TableActions, TableCell, TableDetail, TableNotice, TableRow } from "@/ui/table";
import { datasetAnchor } from "./anchor";
import { deleteDataset, promoteMirror } from "./commands";
import { EditDatasetForm } from "./edit-form";
import { ForkDatasetDialog } from "./fork-dialog";
import { editable } from "./form";
import { MirrorBadge, MirrorPanel } from "./mirror-panel";
import { VisibilityBadge } from "./visibility-select";

export const datasetColumns = ["Dataset", "Visibility", ""] as const;

/**
 * One dataset: its visibility and description, mirror replica status and promotion when mirrored,
 * an edit form on request for who may edit it, and deletion after the typed name.
 */
export function DatasetRow(props: {
  api: Client;
  queryClient: QueryClient;
  project: string;
  dataset: DatasetListed;
  canFork?: boolean;
  canEdit?: boolean;
  canDelete?: boolean;
  canPromote?: boolean;
  now?: number;
}) {
  const {
    dataset,
    canFork = false,
    canEdit = true,
    canDelete = true,
    canPromote = false,
    now = Date.now(),
  } = props;
  const current = editable(dataset);
  const mirror = dataset.mirror ?? undefined;
  const reasonId = useId();
  const forkBlocked = canFork && (mirror?.state === "bootstrapping" || mirror?.state === "failed");
  const forkReasonId = forkBlocked ? reasonId : undefined;
  const [editing, setEditing] = useState(false);
  const [forking, setForking] = useState(false);
  const remove = useConfirmedAction({
    mutation: deleteDataset(props.api, props.queryClient),
    target: { project: props.project, dataset: dataset.name },
    label: "Delete",
    icon: Trash,
    title: "Delete dataset",
    consequence: (question) => (
      <>
        Dataset <code>{question.place}</code> and every document in it are deleted, with its GraphQL
        APIs and its own webhooks. This cannot be undone; the name is free for a new dataset at
        once.
      </>
    ),
  });
  const promote = useConfirmedAction({
    mutation: promoteMirror(props.api, props.queryClient),
    target: {
      project: props.project,
      dataset: dataset.name,
      force: mirror?.state === "failed",
    },
    label: "Promote to writable",
    icon: ArrowUpRight,
    title: "Promote mirror replica to writable",
    consequence: (question) => (
      <>
        Dataset <code>{question.place}</code> will stop being a read-only mirror replica and accept
        production writes, webhooks, and scheduled releases.
        {mirror?.state === "failed" &&
          " The mirror is currently in a failed state; promoting forces cutover with the data currently stored."}
      </>
    ),
  });
  const span = datasetColumns.length;
  return (
    <>
      <TableRow id={datasetAnchor(dataset.name)} className="scroll-mt-20">
        <TableCell>
          <span className="font-mono font-medium wrap-anywhere">{dataset.name}</span>
          {mirror && (
            <span className="ml-2 inline-flex items-center gap-1.5 align-middle">
              <MirrorBadge state={mirror.state} />
            </span>
          )}
          {current?.description && (
            <span className="mt-0.5 block wrap-anywhere text-[0.8125rem] text-muted-foreground">
              {current.description}
            </span>
          )}
        </TableCell>
        <TableCell mobileLabel={datasetColumns[1]}>
          <VisibilityBadge mode={dataset.aclMode} />
        </TableCell>
        <TableActions>
          {canFork && (
            <Button
              variant="ghost"
              size="sm"
              disabled={forkBlocked}
              aria-describedby={forkReasonId}
              onClick={() => setForking(true)}
            >
              <GitFork aria-hidden />
              Fork
            </Button>
          )}
          {current && canEdit && (
            <Button
              variant="ghost"
              size="sm"
              aria-expanded={editing}
              onClick={() => setEditing(!editing)}
            >
              <Pencil aria-hidden />
              Edit
            </Button>
          )}
          {canDelete && remove.button}
        </TableActions>
      </TableRow>
      {mirror && (
        <TableDetail colSpan={span}>
          <MirrorPanel
            forkReasonId={forkReasonId}
            mirror={mirror}
            now={now}
            promote={canPromote && promote.button}
          />
        </TableDetail>
      )}
      {editing && current && canEdit && (
        <TableDetail colSpan={span}>
          <EditDatasetForm {...props} dataset={current} onClose={() => setEditing(false)} />
        </TableDetail>
      )}
      {promote.failure && <TableNotice colSpan={span}>{promote.failure}</TableNotice>}
      {remove.failure && <TableNotice colSpan={span}>{remove.failure}</TableNotice>}
      {forking && canFork && !forkBlocked && (
        <ForkDatasetDialog
          api={props.api}
          queryClient={props.queryClient}
          project={props.project}
          source={dataset}
          onClose={() => setForking(false)}
        />
      )}
      {promote.dialog}
      {remove.dialog}
    </>
  );
}
