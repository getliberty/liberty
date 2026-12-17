import { type QueryClient, useMutation } from "@tanstack/react-query";
import { GitFork } from "lucide-react";
import { useState } from "react";
import { ReviewedSubmit } from "@/features/plan";
import { plannedOf, submitReviewed, withRefusal } from "@/features/writes";
import type { Client } from "@/generated/client";
import type { DatasetListed } from "@/generated/types.gen";
import { Alert } from "@/ui/alert";
import { AlertDialog } from "@/ui/alert-dialog";
import { Button } from "@/ui/button";
import { ChoiceGroup } from "@/ui/choice-group";
import { TextField } from "@/ui/field";
import { forkDataset } from "./commands";
import { checkFork, type ForkDraft, type ForkErrors, forkDraft, forkServerFields } from "./form";
import { VisibilitySelect } from "./visibility-select";

type ForkProps = {
  api: Client;
  queryClient: QueryClient;
  project: string;
  source: DatasetListed;
  onClose: () => void;
};

function useFork({ api, queryClient }: ForkProps) {
  return useMutation(forkDataset(api, queryClient));
}

export function ForkDatasetDialog(props: ForkProps) {
  const fork = useFork(props);
  const applying = fork.isPending && !fork.variables.dryRun;
  return (
    <AlertDialog
      title={
        <span className="flex items-center gap-2">
          <GitFork aria-hidden className="size-4 shrink-0 text-brand" />
          Fork {props.source.name}
        </span>
      }
      description="Create a writable copy in this project. Documents can change independently. Asset files stay shared."
      onCancel={() => {
        if (!applying) props.onClose();
      }}
    >
      <ForkDatasetForm {...props} applying={applying} fork={fork} />
    </AlertDialog>
  );
}

function ForkPoint({
  draft,
  errors,
  edit,
}: {
  draft: ForkDraft;
  errors: ForkErrors;
  edit: (change: Partial<ForkDraft>) => void;
}) {
  return (
    <div className="grid gap-2 rounded-md border border-border bg-muted/40 p-2 sm:p-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-[0.8125rem] font-medium">Fork point</span>
        <ChoiceGroup
          label="Fork point"
          options={[
            { id: "head", label: "Instant" },
            { id: "time", label: "Timestamp" },
            { id: "revision", label: "Revision" },
          ]}
          value={draft.pointKind}
          onChange={(pointKind) => edit({ pointKind })}
        />
      </div>
      {draft.pointKind === "head" && (
        <p className="text-xs leading-relaxed text-muted-foreground">
          Copy the latest documents when you apply the fork.
        </p>
      )}
      {draft.pointKind === "time" && (
        <TextField
          label="Timestamp (RFC 3339)"
          placeholder="2026-12-20T00:00:00Z"
          hint="Include changes up to this instant. Use Z for UTC or include an offset."
          error={errors.atTime}
          code
          value={draft.atTime}
          onValueChange={(atTime) => edit({ atTime })}
        />
      )}
      {draft.pointKind === "revision" && (
        <TextField
          label="Transaction revision"
          placeholder="Transaction ID"
          hint="Copy documents as they stood immediately after this transaction."
          error={errors.atRevision}
          code
          value={draft.atRevision}
          onValueChange={(atRevision) => edit({ atRevision })}
        />
      )}
    </div>
  );
}

function ForkDatasetForm(
  props: ForkProps & { applying: boolean; fork: ReturnType<typeof useFork> },
) {
  const { source, fork } = props;
  const [draft, setDraft] = useState<ForkDraft>(() => forkDraft(source.aclMode));
  const [errors, setErrors] = useState<ForkErrors>({});

  const planned = plannedOf(fork.data);
  const shown = withRefusal(fork.error, forkServerFields, errors);

  function edit(change: Partial<ForkDraft>) {
    setDraft({ ...draft, ...change });
    setErrors({});
    fork.reset();
  }

  function submit() {
    if (fork.isPending) return;
    const check =
      planned && fork.variables
        ? { ok: true as const, input: fork.variables.input }
        : checkFork(props.project, source.name, source.aclMode, draft);
    submitReviewed(check, setErrors, planned, fork.mutate);
  }

  if (props.applying)
    return (
      <p role="status" className="text-sm">
        Forking dataset…
      </p>
    );

  if (fork.data?.kind === "forked") {
    const { name, documentsCopied, assetsLinked } = fork.data.dataset;
    return (
      <>
        <Alert role="status" tone="success" title={`Created ${name}`}>
          Documents copied · {documentsCopied.toLocaleString()}
          <br />
          Assets linked · {assetsLinked.toLocaleString()}
        </Alert>
        <Button className="justify-self-start" onClick={props.onClose}>
          Done
        </Button>
      </>
    );
  }

  return (
    <form
      className="min-w-0"
      noValidate
      aria-label={`Fork ${source.name}`}
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
    >
      <fieldset
        disabled={fork.isPending}
        className="grid min-w-0 gap-3.5"
        aria-busy={fork.isPending}
      >
        {!planned && (
          <>
            <TextField
              label="Target dataset name"
              placeholder={`${source.name}-staging`}
              error={shown.errors.target}
              code
              value={draft.target}
              onValueChange={(target) => edit({ target })}
            />
            <ForkPoint draft={draft} errors={shown.errors} edit={edit} />
            <VisibilitySelect
              value={draft.visibility}
              onChange={(visibility) => edit({ visibility })}
            />
            <TextField
              label="Description (optional)"
              value={draft.description}
              onValueChange={(description) => edit({ description })}
            />
          </>
        )}
        {draft.visibility === "public" && source.aclMode !== "public" && (
          <Alert tone="warning" role="note">
            Anyone will be able to read published documents in this fork.
          </Alert>
        )}
        <ReviewedSubmit
          planned={planned}
          pending={fork.isPending}
          failure={shown.failure}
          review={fork.isPending ? "Reviewing…" : "Review fork"}
          apply="Fork dataset"
          back={planned ? { edit: () => fork.reset() } : { close: props.onClose }}
        />
      </fieldset>
    </form>
  );
}
