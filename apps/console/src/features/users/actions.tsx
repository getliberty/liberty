import { useIsMutating, useMutation } from "@tanstack/react-query";
import { useRouteContext } from "@tanstack/react-router";
import { useState } from "react";
import { maxLengthOf } from "@/features/contract";
import { InvitationCode } from "@/features/invitations/code";
import { emailError } from "@/features/invitations/form";
import { ReviewedSubmit } from "@/features/plan";
import {
  type Changes,
  changes,
  plannedOf,
  type Reviewed,
  reviewedMutation,
  withRefusal,
} from "@/features/writes";
import { userCancelAdminInvite, userInviteAdmin, userRename } from "@/generated/sdk.gen";
import type { UserInviteAdminResponse } from "@/generated/types.gen";
import { vUserInviteAdminBody, vUserRenameBody } from "@/generated/valibot.gen";
import { Button } from "@/ui/button";
import { exactInstant } from "@/ui/dates";
import { TextField } from "@/ui/field";
import type { Account } from "./directory";

type Grant = Extract<UserInviteAdminResponse, { result: unknown }>["result"];
type Draft = { value: string; dryRun: boolean };
type Action<R> = {
  field: "name" | "email";
  label: string;
  initial?: string;
  apply: string;
  done?: string;
  invalidate: Changes;
  validate: (value: string) => string | undefined;
  send: (draft: Draft) => Promise<Reviewed<R>>;
  applied?: (result: R) => void;
};

function ReviewedField<R>(props: Action<R>) {
  const { queryClient } = useRouteContext({ from: "__root__" });
  const [value, setValue] = useState(props.initial ?? "");
  const [error, setError] = useState<string>();
  const mutation = useMutation(
    reviewedMutation(queryClient, props.invalidate, props.send, (result) => {
      props.applied?.(result);
      return { kind: "applied" } as const;
    }),
  );
  const plan = plannedOf(mutation.data);
  const shown = withRefusal(
    mutation.error,
    { [props.field]: props.field },
    { [props.field]: error },
  );
  function reset() {
    mutation.reset();
    setError(undefined);
  }
  return (
    <form
      className="grid max-w-xl gap-4"
      aria-label={props.apply}
      noValidate
      onSubmit={(event) => {
        event.preventDefault();
        const trimmed = value.trim();
        const problem = props.validate(trimmed);
        setError(problem);
        if (problem || mutation.isPending) return;
        mutation.mutate({ value: trimmed, dryRun: !plan });
      }}
    >
      <TextField
        name={props.field}
        label={props.label}
        type={props.field === "email" ? "email" : "text"}
        value={value}
        disabled={mutation.isPending}
        error={shown.errors[props.field]}
        onValueChange={(next) => {
          setValue(next);
          reset();
        }}
      />
      <ReviewedSubmit
        planned={plan}
        pending={mutation.isPending}
        failure={shown.failure}
        done={mutation.data?.kind === "applied" && props.done}
        review="Review change"
        apply={props.apply}
        back={{ edit: reset }}
      />
    </form>
  );
}

export function EditName({ account }: { account: Account }) {
  const { api: client } = useRouteContext({ from: "__root__" });
  const limit = maxLengthOf(vUserRenameBody.entries.input.entries.name);
  return (
    <ReviewedField
      field="name"
      label="Display name"
      initial={account.name ?? ""}
      apply="Save name"
      done="Display name updated."
      invalidate={changes.accounts}
      validate={(name) => {
        if (!name) return "Enter a display name.";
        if (name === account.name) return "Change the name before saving.";
        if (limit !== undefined && Array.from(name).length > limit)
          return `Use at most ${limit} characters.`;
      }}
      send={async ({ value: name, dryRun }) =>
        (
          await userRename({
            client,
            body: { input: { user: account.userId, name }, dryRun },
            throwOnError: true,
          })
        ).data
      }
    />
  );
}

export function AdministratorInvitation() {
  const { api: client } = useRouteContext({ from: "__root__" });
  const writing = useIsMutating() > 0;
  const [issued, reveal] = useState<Grant>();
  const [cancel, setCancel] = useState(false);
  if (issued)
    return (
      <InvitationCode
        heading={`Administrator invitation for ${issued.email}`}
        issued={issued}
        onDone={() => reveal(undefined)}
        expires={exactInstant(issued.expiresAt)}
      />
    );
  const email = {
    field: "email",
    label: "Email",
    invalidate: changes.invitations,
    validate: (value: string) =>
      emailError(value, vUserInviteAdminBody.entries.input.entries.email),
  } as const;
  return (
    <div className="grid max-w-xl gap-4">
      {cancel ? (
        <ReviewedField
          {...email}
          key="cancel"
          apply="Cancel invitation"
          done="Pending invitation canceled."
          send={async ({ value: email, dryRun }) =>
            (
              await userCancelAdminInvite({
                client,
                body: { input: { email }, dryRun },
                throwOnError: true,
              })
            ).data
          }
        />
      ) : (
        <ReviewedField
          {...email}
          key="send"
          apply="Invite administrator"
          applied={reveal}
          send={async ({ value: email, dryRun }) =>
            (
              await userInviteAdmin({
                client,
                body: { input: { email }, dryRun },
                throwOnError: true,
              })
            ).data
          }
        />
      )}
      <Button
        className="justify-self-start"
        disabled={writing}
        variant="ghost"
        size="sm"
        onClick={() => setCancel(!cancel)}
      >
        {cancel ? "Back to invitation" : "Cancel a pending invitation"}
      </Button>
    </div>
  );
}
