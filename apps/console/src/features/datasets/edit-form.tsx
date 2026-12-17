import { type QueryClient, useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { ReviewedSubmit } from "@/features/plan";
import { plannedOf, writeMessage } from "@/features/writes";
import type { Client } from "@/generated/client";
import { TextField } from "@/ui/field";
import { editDataset } from "./commands";
import { checkEdit, type Editable, type EditDraft, editDraft } from "./form";
import { VisibilitySelect } from "./visibility-select";

/** Change a dataset's visibility or description: review the planned change, then apply it. */
export function EditDatasetForm(props: {
  api: Client;
  queryClient: QueryClient;
  project: string;
  dataset: Editable;
  onClose: () => void;
}) {
  const { dataset } = props;
  const [draft, setDraft] = useState<EditDraft>(() => editDraft(dataset));
  const [error, setError] = useState<string>();
  const change = useMutation(editDataset(props.api, props.queryClient));
  const planned = plannedOf(change.data);

  function edit(next: Partial<EditDraft>) {
    setDraft({ ...draft, ...next });
    // Any edit invalidates the reviewed plan.
    change.reset();
  }

  return (
    <form
      noValidate
      className="grid max-w-xl gap-4 rounded-md border border-border bg-background p-4"
      aria-label={`Edit ${dataset.name}`}
      onSubmit={(event) => {
        event.preventDefault();
        const check = checkEdit(props.project, dataset, draft);
        setError(check.ok ? undefined : check.error);
        if (check.ok) change.mutate({ input: check.input, dryRun: !planned });
      }}
    >
      <VisibilitySelect value={draft.visibility} onChange={(visibility) => edit({ visibility })} />
      <TextField
        label="Description"
        hint="Empty it to remove the description."
        value={draft.description}
        onValueChange={(description) => edit({ description })}
      />
      <ReviewedSubmit
        planned={planned}
        pending={change.isPending}
        done={change.data?.kind === "edited" && "Saved."}
        failure={error ?? (change.isError && writeMessage(change.error))}
        review="Review change"
        apply="Apply change"
        back={{ close: props.onClose }}
      />
    </form>
  );
}
