import { type QueryClient, useMutation } from "@tanstack/react-query";
import { useState } from "react";
import type { Ceiling } from "@/features/me/ceiling";
import { RoleField } from "@/features/me/role-options";
import { ReviewedSubmit } from "@/features/plan";
import { plannedOf, submitReviewed, withRefusal } from "@/features/writes";
import type { Client } from "@/generated/client";
import type { RoleBuiltinRole } from "@/generated/types.gen";
import { TextField } from "@/ui/field";
import { createToken, type Minted } from "./commands";
import { checkToken, serverFields, type TokenDraft, type TokenErrors, tokenRoles } from "./form";

const empty: TokenDraft = { label: "", role: "", expires: "" };

/** Label a token, choose its role and expiry, review the planned change, then create it. */
export function CreateTokenForm(props: {
  api: Client;
  queryClient: QueryClient;
  project: string;
  roles: RoleBuiltinRole[];
  ceiling: Ceiling;
  reveal: (minted: Minted) => void;
}) {
  const [draft, setDraft] = useState(empty);
  const [errors, setErrors] = useState<TokenErrors>({});
  const create = useMutation(createToken(props.api, props.queryClient, props.reveal));
  const planned = plannedOf(create.data);
  const shown = withRefusal(create.error, serverFields, errors);

  function edit(change: Partial<TokenDraft>) {
    setDraft({ ...draft, ...change });
    // Any edit invalidates the reviewed plan.
    create.reset();
  }

  return (
    <form
      noValidate
      className="grid max-w-xl gap-4"
      aria-label="Create an API token"
      onSubmit={(event) => {
        event.preventDefault();
        submitReviewed(
          checkToken(props.project, draft, props.roles, new Date()),
          setErrors,
          planned,
          create.mutate,
          () => setDraft(empty),
        );
      }}
    >
      <TextField
        label="Label"
        error={shown.errors.label}
        value={draft.label}
        onValueChange={(label) => edit({ label })}
      />
      <RoleField
        value={draft.role}
        error={shown.errors.role}
        roles={tokenRoles(props.roles)}
        ceiling={props.ceiling}
        onChange={(role) => edit({ role })}
      />
      <TextField
        label="Expires on (optional)"
        error={shown.errors.expires}
        hint="The token stops working at the start of this day, in UTC. Leave it empty for a token that does not expire."
        type="date"
        className="max-w-52"
        value={draft.expires}
        onValueChange={(expires) => edit({ expires })}
      />
      <ReviewedSubmit
        planned={planned}
        pending={create.isPending}
        failure={shown.failure}
        review="Review token"
        apply="Create token"
        back={{ edit: () => create.reset() }}
      />
    </form>
  );
}
