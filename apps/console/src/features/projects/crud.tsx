import { type QueryClient, useMutation } from "@tanstack/react-query";
import { useNavigate, useRouteContext } from "@tanstack/react-router";
import { useState } from "react";
import { useOrganizationNames } from "@/app/shell/organization-names";
import { useStanding } from "@/app/shell/section-access";
import { DeleteResourceCard } from "@/features/confirm/confirmed-action";
import { organizationsAllowing } from "@/features/me/access";
import { ReviewedSubmit } from "@/features/plan";
import { plannedOf, submitReviewed, withRefusal } from "@/features/writes";
import type { Client } from "@/generated/client";
import type { ProjectSummary } from "@/generated/types.gen";
import { Card } from "@/ui/card";
import { Checkbox } from "@/ui/checkbox";
import { Field, TextField } from "@/ui/field";
import { Select } from "@/ui/select";
import { createProject, deleteProject, updateProject } from "./commands";
import {
  checkProjectCreate,
  checkProjectUpdate,
  type ProjectCreateDraft,
  type ProjectCreateErrors,
  projectServerFields,
} from "./form";

export function useProjectCreation(fixedOrganization?: string) {
  const { api, queryClient } = useRouteContext({ from: "__root__" });
  const standing = useStanding();
  const allowed = organizationsAllowing(
    standing.isError ? undefined : standing.data?.result,
    "project.create",
  );
  const organizations = fixedOrganization
    ? allowed.filter((id) => id === fixedOrganization)
    : allowed;
  if (!organizations.length) return undefined;
  return {
    label: "New project",
    description: "Review the change first. Creating a project makes you its administrator.",
    form: (
      <CreateProjectForm
        api={api}
        queryClient={queryClient}
        organizations={organizations}
        fixedOrganization={fixedOrganization}
      />
    ),
  };
}

/** Create a new project inside an authorized organization. */
export function CreateProjectForm(props: {
  api: Client;
  queryClient: QueryClient;
  organizations: readonly string[];
  fixedOrganization?: string;
}) {
  const names = useOrganizationNames();
  const initialOrg = props.fixedOrganization ?? props.organizations[0] ?? "";
  const [draft, setDraft] = useState<ProjectCreateDraft>({
    organization: initialOrg,
    displayName: "",
    createDefaultCorsOrigin: true,
  });
  const [errors, setErrors] = useState<ProjectCreateErrors>({});
  const create = useMutation(createProject(props.api, props.queryClient));
  const planned = plannedOf(create.data);
  const shown = withRefusal(create.error, projectServerFields, errors);

  function edit(change: Partial<ProjectCreateDraft>) {
    setDraft((prev) => ({ ...prev, ...change }));
    create.reset();
  }

  return (
    <form
      noValidate
      className="grid max-w-xl gap-4"
      aria-label="Create a project"
      onSubmit={(event) => {
        event.preventDefault();
        submitReviewed(checkProjectCreate(draft), setErrors, planned, create.mutate, () =>
          setDraft({
            organization: initialOrg,
            displayName: "",
            createDefaultCorsOrigin: true,
          }),
        );
      }}
    >
      {!props.fixedOrganization && (
        <Field label="Organization" error={shown.errors.organization}>
          {(control) => (
            <Select
              {...control}
              value={draft.organization}
              onChange={(event) => edit({ organization: event.currentTarget.value })}
            >
              {props.organizations.map((id) => (
                <option key={id} value={id}>
                  {names?.get(id) ?? id} ({id})
                </option>
              ))}
            </Select>
          )}
        </Field>
      )}
      <TextField
        label="Display name"
        error={shown.errors.displayName}
        placeholder="Marketing site"
        value={draft.displayName}
        onValueChange={(displayName) => edit({ displayName })}
      />
      <Checkbox
        checked={draft.createDefaultCorsOrigin}
        onCheckedChange={(createDefaultCorsOrigin) => edit({ createDefaultCorsOrigin })}
      >
        Allow Studio dev origin (http://localhost:3333) with credentials
      </Checkbox>
      <ReviewedSubmit
        planned={planned}
        pending={create.isPending}
        done={
          create.data?.kind === "created" &&
          `Created project ${create.data.project.displayName} (${create.data.project.id}).`
        }
        failure={shown.failure}
        review="Review project"
        apply="Create project"
        back={{ edit: () => create.reset() }}
      />
    </form>
  );
}

/** Rename a project's display name (role-gated on `project.update`). */
export function EditProjectCard(props: {
  api: Client;
  queryClient: QueryClient;
  project: ProjectSummary;
}) {
  const { project } = props;
  const [displayName, setDisplayName] = useState(project.displayName);
  const [error, setError] = useState<string>();
  const [notice, setNotice] = useState<string>();
  const update = useMutation(updateProject(props.api, props.queryClient));
  const planned = plannedOf(update.data);
  const shown = withRefusal(update.error, projectServerFields, error ? { displayName: error } : {});

  return (
    <Card title="Rename project">
      <form
        noValidate
        className="grid max-w-xl gap-4"
        aria-label="Edit project settings"
        onSubmit={(event) => {
          event.preventDefault();
          const check = checkProjectUpdate(project.id, project.displayName, displayName);
          setError(check.ok ? undefined : check.error);
          setNotice(!check.ok && check.unchanged ? "Enter a different display name." : undefined);
          if (!check.ok) return;
          update.mutate({ input: check.input, dryRun: !planned });
        }}
      >
        <TextField
          label="Display name"
          error={shown.errors.displayName}
          value={displayName}
          onValueChange={(value) => {
            setDisplayName(value);
            setError(undefined);
            setNotice(undefined);
            update.reset();
          }}
        />
        <ReviewedSubmit
          planned={planned}
          pending={update.isPending}
          done={update.data?.kind === "updated" && "Saved project name."}
          failure={notice ?? shown.failure}
          review="Review rename"
          apply="Save name"
          back={{ edit: () => update.reset() }}
        />
      </form>
    </Card>
  );
}

/** Delete an empty project with typed confirmation (role-gated on `project.delete`). */
export function DeleteProjectCard(props: {
  api: Client;
  queryClient: QueryClient;
  project: ProjectSummary;
}) {
  const navigate = useNavigate();
  return (
    <DeleteResourceCard
      title="Delete project"
      description="Delete this project once every dataset inside it has been deleted and purged."
      mutation={deleteProject(props.api, props.queryClient)}
      target={{ project: props.project.id }}
      label="Delete project"
      onDeleted={() => void navigate({ to: "/projects" })}
      consequence={(question) => (
        <>
          Project <code>{question.subject}</code> ({props.project.displayName}) will be permanently
          deleted. This cannot be undone.
        </>
      )}
    />
  );
}
