import { type QueryClient, useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { ReviewedSubmit } from "@/features/plan";
import { plannedOf, withRefusal } from "@/features/writes";
import type { Client } from "@/generated/client";
import { Alert } from "@/ui/alert";
import { Checkbox } from "@/ui/checkbox";
import { FieldGroup, TextField } from "@/ui/field";
import { addOrigin } from "./commands";
import { checkOrigin, type OriginDraft, type OriginErrors, serverFields } from "./form";

const empty: OriginDraft = { origin: "", allowCredentials: false };

/** The credentials choice, and what it means whenever the box is ticked. */
export function CredentialsChoice(props: {
  checked: boolean;
  error?: string;
  onChange: (checked: boolean) => void;
}) {
  return (
    <FieldGroup label="Credentials" srOnlyLabel error={props.error} className="grid gap-2">
      <Checkbox
        checked={props.checked}
        invalid={Boolean(props.error)}
        onCheckedChange={props.onChange}
      >
        Allow credentials
      </Checkbox>
      {props.checked && (
        <Alert tone="warning" role="note">
          Pages on this origin can then send a signed-in visitor's session or token and act as them
          in this project. Allow credentials only for an origin you control, such as your own
          Studio.
        </Alert>
      )}
    </FieldGroup>
  );
}

/** Enter an origin, review the planned change, then allow it. */
export function AddOriginForm(props: { api: Client; queryClient: QueryClient; project: string }) {
  const [draft, setDraft] = useState(empty);
  const [errors, setErrors] = useState<OriginErrors>({});
  const add = useMutation(addOrigin(props.api, props.queryClient));
  const planned = plannedOf(add.data);
  const shown = withRefusal(add.error, serverFields, errors);

  function edit(change: Partial<OriginDraft>) {
    setDraft({ ...draft, ...change });
    // Any edit invalidates the reviewed plan.
    add.reset();
  }

  return (
    <form
      noValidate
      className="grid max-w-xl gap-4"
      aria-label="Add an origin"
      onSubmit={(event) => {
        event.preventDefault();
        const check = checkOrigin(props.project, draft);
        setErrors(check.ok ? {} : check.errors);
        if (!check.ok) return;
        add.mutate(
          { input: check.input, dryRun: !planned },
          { onSuccess: ({ kind }) => kind === "added" && setDraft(empty) },
        );
      }}
    >
      <TextField
        label="Origin"
        error={shown.errors.origin}
        code
        placeholder="https://studio.example.com"
        value={draft.origin}
        onValueChange={(origin) => edit({ origin })}
      />
      <CredentialsChoice
        checked={draft.allowCredentials}
        error={shown.errors.allowCredentials}
        onChange={(allowCredentials) => edit({ allowCredentials })}
      />
      <ReviewedSubmit
        planned={planned}
        pending={add.isPending}
        done={add.data?.kind === "added" && `Allowed ${add.data.origin.origin}.`}
        failure={shown.failure}
        review="Review origin"
        apply="Add origin"
        back={{ edit: () => add.reset() }}
      />
    </form>
  );
}
