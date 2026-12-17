import { type QueryClient, useMutation } from "@tanstack/react-query";
import { useState } from "react";
import type { Ceiling } from "@/features/me/ceiling";
import { RoleField } from "@/features/me/role-options";
import { ReviewedSubmit } from "@/features/plan";
import { plannedOf, withRefusal } from "@/features/writes";
import type { Client } from "@/generated/client";
import type { RoleBuiltinRole } from "@/generated/types.gen";
import { TextField } from "@/ui/field";
import { checkInvite, type InviteDraft, type InviteErrors, serverFields } from "./form";
import { createInvite, type Issued } from "./issue";

const empty: InviteDraft = { email: "", role: "" };

export function InviteForm(props: {
  api: Client;
  queryClient: QueryClient;
  project: string;
  roles: RoleBuiltinRole[];
  ceiling: Ceiling;
  reveal: (issued: Issued) => void;
}) {
  const { project, roles } = props;
  const [draft, setDraft] = useState(empty);
  const [errors, setErrors] = useState<InviteErrors>({});
  const invite = useMutation(createInvite(props.api, props.queryClient, props.reveal));
  const planned = plannedOf(invite.data);
  const shown = withRefusal(invite.error, serverFields, errors);

  function edit(change: Partial<InviteDraft>) {
    setDraft({ ...draft, ...change });
    // Any edit invalidates the reviewed plan.
    invite.reset();
  }

  function submit(dryRun: boolean) {
    const check = checkInvite(project, draft, roles);
    setErrors(check.ok ? {} : check.errors);
    if (!check.ok) return;
    invite.mutate(
      { input: check.input, dryRun },
      { onSuccess: ({ kind }) => kind === "issued" && setDraft(empty) },
    );
  }

  return (
    <form
      noValidate
      className="grid max-w-xl gap-4"
      aria-label="Invite a member"
      onSubmit={(event) => {
        event.preventDefault();
        submit(!planned);
      }}
    >
      <TextField
        label="Email"
        error={shown.errors.email}
        type="email"
        value={draft.email}
        onValueChange={(email) => edit({ email })}
      />
      <RoleField
        value={draft.role}
        error={shown.errors.role}
        roles={roles}
        ceiling={props.ceiling}
        onChange={(role) => edit({ role })}
      />
      <ReviewedSubmit
        planned={planned}
        pending={invite.isPending}
        failure={shown.failure}
        review="Review invitation"
        apply="Send invitation"
        back={{ edit: () => invite.reset() }}
      />
    </form>
  );
}
