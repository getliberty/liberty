import { type QueryClient, useMutation } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { DeleteResourceCard } from "@/features/confirm/confirmed-action";
import { ReviewedSubmit } from "@/features/plan";
import { plannedOf, submitReviewed, withRefusal } from "@/features/writes";
import type { Client } from "@/generated/client";
import type { OrgSummary } from "@/generated/types.gen";
import { Card } from "@/ui/card";
import { FieldRow, TextField } from "@/ui/field";
import { createOrganization, deleteOrganization, updateOrganization } from "./commands";
import {
  checkOrgCreate,
  checkOrgUpdate,
  type OrgDraft,
  type OrgErrors,
  orgServerFields,
} from "./form";

const emptyDraft: OrgDraft = { name: "", slug: "" };

/** Create a new organization (instance administrators only). */
export function CreateOrganizationForm(props: { api: Client; queryClient: QueryClient }) {
  const [draft, setDraft] = useState<OrgDraft>(emptyDraft);
  const [errors, setErrors] = useState<OrgErrors>({});
  const create = useMutation(createOrganization(props.api, props.queryClient));
  const planned = plannedOf(create.data);
  const shown = withRefusal(create.error, orgServerFields, errors);

  function edit(change: Partial<OrgDraft>) {
    setDraft((prev) => ({ ...prev, ...change }));
    create.reset();
  }

  return (
    <form
      noValidate
      className="grid max-w-xl gap-4"
      aria-label="Create an organization"
      onSubmit={(event) => {
        event.preventDefault();
        submitReviewed(checkOrgCreate(draft), setErrors, planned, create.mutate, () =>
          setDraft(emptyDraft),
        );
      }}
    >
      <TextField
        label="Name"
        error={shown.errors.name}
        placeholder="Acme Publishing"
        value={draft.name}
        onValueChange={(name) => edit({ name })}
      />
      <TextField
        label="Slug (optional)"
        error={shown.errors.slug}
        hint="Lowercase letters, digits and single hyphens, such as acme-publishing."
        code
        placeholder="acme-publishing"
        value={draft.slug}
        onValueChange={(slug) => edit({ slug })}
      />
      <ReviewedSubmit
        planned={planned}
        pending={create.isPending}
        done={
          create.data?.kind === "created" &&
          `Created organization ${create.data.organization.name} (${create.data.organization.id}).`
        }
        failure={shown.failure}
        review="Review organization"
        apply="Create organization"
        back={{ edit: () => create.reset() }}
      />
    </form>
  );
}

/** Rename an organization or change/clear its slug (organization administrators). */
export function EditOrganizationCard(props: {
  api: Client;
  queryClient: QueryClient;
  organization: OrgSummary;
}) {
  const { organization } = props;
  const [draft, setDraft] = useState<OrgDraft>({
    name: organization.name,
    slug: organization.slug ?? "",
  });
  const [errors, setErrors] = useState<OrgErrors>({});
  const [notice, setNotice] = useState<string>();
  const update = useMutation(updateOrganization(props.api, props.queryClient));
  const planned = plannedOf(update.data);
  const shown = withRefusal(update.error, orgServerFields, errors);

  function edit(change: Partial<OrgDraft>) {
    setDraft((prev) => ({ ...prev, ...change }));
    setNotice(undefined);
    update.reset();
  }

  return (
    <Card title="Name and slug">
      <form
        noValidate
        className="grid gap-4"
        aria-label="Edit organization settings"
        onSubmit={(event) => {
          event.preventDefault();
          const check = checkOrgUpdate(organization, draft);
          setErrors(check.ok ? {} : check.errors);
          setNotice(
            !check.ok && check.unchanged ? "Change the name or slug before saving." : undefined,
          );
          if (!check.ok) return;
          update.mutate({ input: check.input, dryRun: !planned });
        }}
      >
        <FieldRow>
          <TextField
            label="Name"
            error={shown.errors.name}
            value={draft.name}
            onValueChange={(name) => edit({ name })}
          />
          <TextField
            label="Slug (optional)"
            error={shown.errors.slug}
            hint="Leave empty to remove the URL slug."
            code
            value={draft.slug}
            onValueChange={(slug) => edit({ slug })}
          />
        </FieldRow>
        <ReviewedSubmit
          planned={planned}
          pending={update.isPending}
          done={update.data?.kind === "updated" && "Saved organization settings."}
          failure={notice ?? shown.failure}
          review="Review change"
          apply="Save changes"
          back={{ edit: () => update.reset() }}
        />
      </form>
    </Card>
  );
}

/** Delete an empty organization with typed confirmation (never `default`). */
export function DeleteOrganizationCard(props: {
  api: Client;
  queryClient: QueryClient;
  organization: OrgSummary;
}) {
  const navigate = useNavigate();
  return (
    <DeleteResourceCard
      title="Delete organization"
      description="Only empty organizations can be deleted. The default organization is protected."
      mutation={deleteOrganization(props.api, props.queryClient)}
      target={{ organization: props.organization.id }}
      label="Delete organization"
      onDeleted={() => void navigate({ to: "/organizations" })}
      consequence={(question) => (
        <>
          Organization <code>{question.subject}</code> ({props.organization.name}) will be
          permanently deleted. This cannot be undone.
        </>
      )}
    />
  );
}
