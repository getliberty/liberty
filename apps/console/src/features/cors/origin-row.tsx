import type { QueryClient } from "@tanstack/react-query";
import { ShieldAlert, Trash } from "lucide-react";
import { useConfirmedAction } from "@/features/confirm/confirmed-action";
import type { Client } from "@/generated/client";
import type { CorsOrigin } from "@/generated/types.gen";
import { Badge } from "@/ui/badge";
import { dayOf } from "@/ui/dates";
import { Ident } from "@/ui/ident";
import { TableActions, TableCell, TableNotice, TableRow } from "@/ui/table";
import { deleteOrigin } from "./commands";

export const originColumns = ["Origin", "Credentials", "Added", ""] as const;

/** One allowed origin: whether it sends credentials, and deletion after the typed id. */
export function OriginRow(props: {
  api: Client;
  queryClient: QueryClient;
  origin: CorsOrigin;
  canDelete?: boolean;
}) {
  const { origin, canDelete = true } = props;
  const remove = useConfirmedAction({
    mutation: deleteOrigin(props.api, props.queryClient),
    target: { project: origin.project, id: origin.id },
    label: "Delete",
    icon: Trash,
    title: "Delete origin",
    consequence: (question) => (
      <>
        Browsers on <code>{origin.origin}</code> (id <code>{question.subject}</code>) can no longer
        call project <code>{question.place}</code>, within seconds on every server.
      </>
    ),
  });
  return (
    <>
      <TableRow>
        <TableCell>
          <span className="block font-mono font-medium wrap-anywhere">{origin.origin}</span>
          <Ident value={String(origin.id)} label="origin id" />
        </TableCell>
        <TableCell>
          {origin.allowCredentials ? (
            <Badge tone="warning">
              <ShieldAlert aria-hidden />
              Credentials allowed
            </Badge>
          ) : (
            <Badge>No credentials</Badge>
          )}
        </TableCell>
        <TableCell className="whitespace-nowrap text-muted-foreground">
          {dayOf(origin.createdAt)}
        </TableCell>
        <TableActions>{canDelete && remove.button}</TableActions>
      </TableRow>
      {remove.failure && <TableNotice colSpan={originColumns.length}>{remove.failure}</TableNotice>}
      {remove.dialog}
    </>
  );
}
