import type { QueryClient } from "@tanstack/react-query";
import type { Ceiling } from "@/features/me/ceiling";
import type { Client } from "@/generated/client";
import type { AccessRequestAccessRequest, RoleBuiltinRole } from "@/generated/types.gen";
import { Badge, type BadgeTone } from "@/ui/badge";
import { clip } from "@/ui/clip";
import { Ident } from "@/ui/ident";
import { RelativeTime } from "@/ui/relative-time";
import { TableCell, TableRow } from "@/ui/table";
import { RequestActions } from "./request-actions";
import { RequestUrl } from "./request-url";
import { maxNote } from "./text";

export const requestColumns = ["Request", "Status", "Decision"] as const;

const kinds = {
  access: "Access to the project",
  role: "A different role",
} satisfies Record<AccessRequestAccessRequest["type"], string>;

const statuses = {
  pending: { label: "Pending", tone: "brand" },
  accepted: { label: "Approved", tone: "success" },
  declined: { label: "Declined", tone: "neutral" },
} satisfies Record<AccessRequestAccessRequest["status"], { label: string; tone: BadgeTone }>;

export function RequestRow(props: {
  api: Client;
  queryClient: QueryClient;
  request: AccessRequestAccessRequest;
  roles: RoleBuiltinRole[];
  ceiling: Ceiling;
  now: number;
  canApprove?: boolean;
  canDecline?: boolean;
}) {
  const { request, roles } = props;
  const wanted = request.requestedRole;
  const title = roles.find(({ name }) => name === wanted)?.title ?? wanted;
  const status = statuses[request.status];
  return (
    <TableRow>
      <TableCell className="max-w-md">
        <span className="block font-medium">{kinds[request.type]}</span>
        <Ident value={request.requestedBy} label="requester id" />
        {title && <span className="block text-[0.8125rem]">Asks for {title}</span>}
        {request.note && (
          <q className="mt-1.5 block border-l-2 border-border pl-2.5 text-[0.8125rem] text-muted-foreground italic wrap-anywhere">
            {clip(request.note, maxNote)}
          </q>
        )}
        {request.requestUrl && <RequestUrl raw={request.requestUrl} />}
      </TableCell>
      <TableCell className="whitespace-nowrap">
        <Badge tone={status.tone}>{status.label}</Badge>
        <RelativeTime
          at={request.createdAt}
          now={props.now}
          className="mt-1 block text-[0.8125rem] text-muted-foreground"
        />
      </TableCell>
      <TableCell className="min-w-72">
        {request.status === "pending" && (
          <RequestActions
            api={props.api}
            queryClient={props.queryClient}
            request={request}
            roles={roles}
            ceiling={props.ceiling}
            canApprove={props.canApprove}
            canDecline={props.canDecline}
          />
        )}
      </TableCell>
    </TableRow>
  );
}
