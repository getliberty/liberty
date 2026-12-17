import { type QueryClient, useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { ReviewedSubmit } from "@/features/plan";
import { plannedOf, withRefusal } from "@/features/writes";
import type { Client } from "@/generated/client";
import { Checkbox } from "@/ui/checkbox";
import { TextField } from "@/ui/field";
import { createDataset } from "./commands";
import { checkDataset, type DatasetDraft, type DatasetErrors, serverFields } from "./form";
import { VisibilitySelect } from "./visibility-select";

const empty: DatasetDraft = {
  name: "",
  visibility: "public",
  description: "",
  embeddings: false,
  projection: "",
};

/** Name a dataset and choose who reads it, review the planned change, then create it. */
export function CreateDatasetForm(props: {
  api: Client;
  queryClient: QueryClient;
  project: string;
}) {
  const [draft, setDraft] = useState(empty);
  const [errors, setErrors] = useState<DatasetErrors>({});
  const create = useMutation(createDataset(props.api, props.queryClient));
  const planned = plannedOf(create.data);
  const shown = withRefusal(create.error, serverFields, errors);

  function edit(change: Partial<DatasetDraft>) {
    setDraft({ ...draft, ...change });
    // Any edit invalidates the reviewed plan.
    create.reset();
  }

  function submit(dryRun: boolean) {
    const check = checkDataset(props.project, draft);
    setErrors(check.ok ? {} : check.errors);
    if (!check.ok) return;
    create.mutate(
      { input: check.input, dryRun },
      { onSuccess: ({ kind }) => kind === "created" && setDraft(empty) },
    );
  }

  return (
    <form
      noValidate
      className="grid max-w-xl gap-4"
      aria-label="Create a dataset"
      onSubmit={(event) => {
        event.preventDefault();
        submit(!planned);
      }}
    >
      <TextField
        label="Name"
        error={shown.errors.name}
        code
        value={draft.name}
        onValueChange={(name) => edit({ name })}
      />
      <VisibilitySelect value={draft.visibility} onChange={(visibility) => edit({ visibility })} />
      <TextField
        label="Description (optional)"
        value={draft.description}
        onValueChange={(description) => edit({ description })}
      />
      <Checkbox checked={draft.embeddings} onCheckedChange={(embeddings) => edit({ embeddings })}>
        Index for semantic search (embeddings)
      </Checkbox>
      {draft.embeddings && (
        <TextField
          label="Projection (optional)"
          hint="A GROQ projection of what to index; leave it empty for the server's default. It is set when the dataset is made: an edit cannot change it."
          code
          placeholder="{title, body}"
          value={draft.projection}
          onValueChange={(projection) => edit({ projection })}
        />
      )}
      <ReviewedSubmit
        planned={planned}
        pending={create.isPending}
        done={create.data?.kind === "created" && `Created dataset ${create.data.dataset.name}.`}
        failure={shown.failure}
        review="Review dataset"
        apply="Create dataset"
        back={{ edit: () => create.reset() }}
      />
    </form>
  );
}
