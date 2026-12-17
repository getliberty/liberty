import { type QueryClient, useMutation } from "@tanstack/react-query";
import { Check } from "lucide-react";
import { useState } from "react";
import type { Ceiling } from "@/features/me/ceiling";
import { RoleOptions } from "@/features/me/role-options";
import { writeMessage } from "@/features/writes";
import type { Client } from "@/generated/client";
import type { AccessRequestAccessRequest, RoleBuiltinRole } from "@/generated/types.gen";
import { Button } from "@/ui/button";
import { FormStatus } from "@/ui/form-status";
import { Select } from "@/ui/select";
import { approveRequest, declineRequest } from "./queries";

/**
 * Approve with a role (the requested one by default, when your own role admits it) or decline
 * after one confirmation.
 */
export function RequestActions(props: {
  api: Client;
  queryClient: QueryClient;
  request: AccessRequestAccessRequest;
  roles: RoleBuiltinRole[];
  ceiling: Ceiling;
  canApprove?: boolean;
  canDecline?: boolean;
}) {
  const { request, roles, canApprove = true, canDecline = true } = props;
  const wanted = request.requestedRole ?? "";
  const requested = roles.some(({ name }) => name === wanted) && props.ceiling.has(wanted);
  const [role, setRole] = useState(requested ? wanted : "");
  const [declining, setDeclining] = useState(false);
  const approve = useMutation(approveRequest(props.api, props.queryClient));
  const decline = useMutation(declineRequest(props.api, props.queryClient));
  const input = { project: request.project, request: request.id };
  const busy = approve.isPending || decline.isPending;
  const failure = approve.error ?? decline.error;

  if (!canApprove && !canDecline) return null;

  return (
    <div className="grid gap-2">
      <div className="flex flex-wrap items-center gap-2">
        {canApprove && (
          <>
            <div className="min-w-40 flex-1">
              <Select
                aria-label="Role"
                value={role}
                onChange={(event) => setRole(event.currentTarget.value)}
              >
                <option value="">Choose a role</option>
                <RoleOptions roles={roles} ceiling={props.ceiling} />
              </Select>
            </div>
            <Button
              size="sm"
              disabled={busy || !role}
              onClick={() => approve.mutate({ body: { input: { ...input, role } } })}
            >
              <Check aria-hidden />
              Approve
            </Button>
          </>
        )}
        {canDecline && !declining && (
          <Button
            variant="destructive-ghost"
            size="sm"
            disabled={busy}
            onClick={() => setDeclining(true)}
          >
            Decline
          </Button>
        )}
      </div>
      {canDecline && declining && (
        <div className="flex flex-wrap items-center gap-2 rounded-md bg-destructive-subtle px-2.5 py-1.5 text-[0.8125rem]">
          <span className="mr-auto">Decline this request?</span>
          <Button
            variant="destructive"
            size="sm"
            disabled={busy}
            onClick={() => decline.mutate({ body: { input } })}
          >
            Decline request
          </Button>
          <Button variant="ghost" size="sm" onClick={() => setDeclining(false)}>
            Keep it
          </Button>
        </div>
      )}
      <FormStatus failure={failure && writeMessage(failure)} />
    </div>
  );
}
