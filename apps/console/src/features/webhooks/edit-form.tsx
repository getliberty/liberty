import { type QueryClient, useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { ReviewedSubmit } from "@/features/plan";
import { plannedOf } from "@/features/writes";
import type { Client } from "@/generated/client";
import type { HookHook } from "@/generated/types.gen";
import { updateHook } from "./commands";
import { DeliveryFields } from "./delivery-fields";
import { changedSettings, draftOf, updateInput } from "./form";
import { HookFields } from "./hook-fields";
import { useHookDraft } from "./use-hook-draft";

/** Change a webhook: only what changed is sent, reviewed first, then applied. */
export function EditHookForm(props: {
  api: Client;
  queryClient: QueryClient;
  hook: HookHook;
  datasets: readonly string[];
  onClose: () => void;
}) {
  const { hook } = props;
  const change = useMutation(updateHook(props.api, props.queryClient));
  const form = useHookDraft(draftOf(hook), change);
  const [unchanged, setUnchanged] = useState(false);
  const planned = plannedOf(change.data);
  return (
    <form
      noValidate
      className="grid gap-4"
      aria-label={`Edit ${hook.name}`}
      onSubmit={(event) => {
        event.preventDefault();
        if (!form.checked()) return;
        const input = updateInput(hook, form.draft);
        setUnchanged(changedSettings(input) === 0);
        if (changedSettings(input) === 0) return;
        change.mutate(
          { input, dryRun: !planned },
          {
            onSuccess: (outcome) =>
              outcome.kind === "updated" && form.applied("Saved.", form.draft),
          },
        );
      }}
    >
      <HookFields {...form.fields} datasets={props.datasets} />
      <DeliveryFields {...form.fields} signed={hook.hasSecret} />
      <ReviewedSubmit
        planned={planned}
        pending={change.isPending}
        done={form.done}
        failure={unchanged ? "Nothing has changed yet." : form.failure}
        review="Review change"
        apply="Apply change"
        back={{ close: props.onClose }}
      />
    </form>
  );
}
