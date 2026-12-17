import { type QueryClient, useMutation } from "@tanstack/react-query";
import { Ban, RefreshCw } from "lucide-react";
import { useConfirmedAction } from "@/features/confirm/confirmed-action";
import { writeMessage } from "@/features/writes";
import type { Client } from "@/generated/client";
import type { InviteInvitation } from "@/generated/types.gen";
import { Badge, type BadgeTone } from "@/ui/badge";
import { Button } from "@/ui/button";
import { clip } from "@/ui/clip";
import { dayOf } from "@/ui/dates";
import { Ident } from "@/ui/ident";
import { TableActions, TableCell, TableNotice, TableRow } from "@/ui/table";
import { type Issued, reissueInvite } from "./issue";
import { revokeMutation } from "./revoke";

export const invitationColumns = ["Invitee", "Role", "Status", ""] as const;

// Addresses are requester text: show at most this much of one.
const shownEmail = 120;

function standing(
  { status, expiresAt }: InviteInvitation,
  now: number,
): { tone: BadgeTone; label: string } {
  if (status !== "pending") {
    return status === "accepted"
      ? { tone: "success", label: "Accepted" }
      : { tone: "neutral", label: "Revoked" };
  }
  return Date.parse(expiresAt) <= now
    ? { tone: "neutral", label: "Expired" }
    : { tone: "brand", label: `Pending until ${dayOf(expiresAt)}` };
}

export function InvitationRow(props: {
  api: Client;
  queryClient: QueryClient;
  invitation: InviteInvitation;
  roleTitle: string;
  reveal: (issued: Issued) => void;
  canReissue?: boolean;
  canRevoke?: boolean;
}) {
  const { invitation, canReissue = true, canRevoke = true } = props;
  const reissue = useMutation(reissueInvite(props.api, props.queryClient, props.reveal));
  const target = { project: invitation.project, invite: invitation.id };
  const revoke = useConfirmedAction({
    mutation: revokeMutation(props.api, props.queryClient),
    target,
    label: "Revoke",
    icon: Ban,
    title: "Revoke invitation",
    consequence: (question) => (
      <>
        The invite code for <code>{question.subject}</code> in project <code>{question.place}</code>{" "}
        stops working. The invitee would need a new invitation.
      </>
    ),
  });
  const notice = revoke.failure ?? (reissue.error ? writeMessage(reissue.error) : undefined);
  const status = standing(invitation, Date.now());
  return (
    <>
      <TableRow>
        <TableCell>
          <span className="block font-medium wrap-anywhere">
            {clip(invitation.email, shownEmail)}
          </span>
          <Ident value={invitation.id} label="invitation id" />
        </TableCell>
        <TableCell>{props.roleTitle}</TableCell>
        <TableCell>
          <Badge tone={status.tone}>{status.label}</Badge>
        </TableCell>
        <TableActions>
          {invitation.status === "pending" && (
            <>
              {canReissue && (
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={reissue.isPending}
                  onClick={() => reissue.mutate(target)}
                >
                  <RefreshCw aria-hidden />
                  Reissue code
                </Button>
              )}
              {canRevoke && revoke.button}
            </>
          )}
        </TableActions>
      </TableRow>
      {notice && <TableNotice colSpan={invitationColumns.length}>{notice}</TableNotice>}
      {revoke.dialog}
    </>
  );
}
