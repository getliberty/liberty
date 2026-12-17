import { type QueryClient, useMutation } from "@tanstack/react-query";
import { ReviewedSubmit } from "@/features/plan";
import { plannedOf } from "@/features/writes";
import type { Client } from "@/generated/client";
import { createHook, type Signed } from "./commands";
import { DeliveryFields } from "./delivery-fields";
import { blankDraft, createInput } from "./form";
import { HookFields } from "./hook-fields";
import { useHookDraft } from "./use-hook-draft";

/** Describe a webhook, review the planned change, then create it. */
export function CreateHookForm(props: {
  api: Client;
  queryClient: QueryClient;
  project: string;
  datasets: readonly string[];
  reveal: (signed: Signed) => void;
}) {
  const create = useMutation(createHook(props.api, props.queryClient, props.reveal));
  const form = useHookDraft(blankDraft, create);
  const planned = plannedOf(create.data);
  return (
    <form
      noValidate
      className="grid max-w-2xl gap-4"
      aria-label="Create a webhook"
      onSubmit={(event) => {
        event.preventDefault();
        if (!form.checked()) return;
        create.mutate(
          { input: createInput(props.project, form.draft), dryRun: !planned },
          {
            onSuccess: (outcome) =>
              outcome.kind === "created" && form.applied(`Created ${outcome.hook.name}.`),
          },
        );
      }}
    >
      <HookFields {...form.fields} datasets={props.datasets} />
      <DeliveryFields {...form.fields} />
      <ReviewedSubmit
        planned={planned}
        pending={create.isPending}
        done={form.done}
        failure={form.failure}
        review="Review webhook"
        apply="Create webhook"
        back={{ edit: () => create.reset() }}
      />
    </form>
  );
}
