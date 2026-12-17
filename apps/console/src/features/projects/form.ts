import { is } from "valibot";
import { maxLengthOf } from "@/features/contract";
import type { ProjectCreate, ProjectUpdate } from "@/generated/types.gen";
import { vProjectCreate } from "@/generated/valibot.gen";

export type ProjectCreateDraft = {
  organization: string;
  displayName: string;
  createDefaultCorsOrigin: boolean;
};

export type ProjectCreateErrors = Partial<Record<"organization" | "displayName", string>>;

export const projectServerFields: Partial<Record<string, "organization" | "displayName">> = {
  organization: "organization",
  display_name: "displayName",
};

const nameRule = vProjectCreate.entries.display_name;

export function checkProjectName(raw: string): string | undefined {
  const name = raw.trim();
  if (!name) return "Enter a project name.";
  if (!is(nameRule, name)) {
    return `Use at most ${maxLengthOf(nameRule)} characters.`;
  }
  return undefined;
}

export function checkProjectCreate(
  draft: ProjectCreateDraft,
): { ok: true; input: ProjectCreate } | { ok: false; errors: ProjectCreateErrors } {
  const errors: ProjectCreateErrors = {};
  if (!draft.organization) errors.organization = "Choose an organization.";
  const nameError = checkProjectName(draft.displayName);
  if (nameError) errors.displayName = nameError;
  if (errors.organization || errors.displayName) return { ok: false, errors };
  return {
    ok: true,
    input: {
      organization: draft.organization,
      display_name: draft.displayName.trim(),
      create_default_cors_origin: draft.createDefaultCorsOrigin,
    },
  };
}

export function checkProjectUpdate(
  project: string,
  currentName: string,
  draftName: string,
): { ok: true; input: ProjectUpdate } | { ok: false; error?: string; unchanged?: boolean } {
  const error = checkProjectName(draftName);
  if (error) return { ok: false, error };
  const trimmed = draftName.trim();
  if (trimmed === currentName) return { ok: false, unchanged: true };
  return { ok: true, input: { project, display_name: trimmed } };
}
