import { is } from "valibot";
import { maxLengthOf } from "@/features/contract";
import type { OrgCreate, OrgSummary, OrgUpdate } from "@/generated/types.gen";
import { vOrgCreate } from "@/generated/valibot.gen";

export type OrgDraft = { name: string; slug: string };
export type OrgErrors = Partial<Record<keyof OrgDraft, string>>;

export const orgServerFields: Partial<Record<string, keyof OrgDraft>> = {
  name: "name",
  slug: "slug",
};

const nameRule = vOrgCreate.entries.name;
const slugRule = vOrgCreate.entries.slug;

function validateFields(draft: OrgDraft): OrgErrors {
  const errors: OrgErrors = {};
  const name = draft.name.trim();
  const slug = draft.slug.trim();
  if (!name) errors.name = "Enter an organization name.";
  else if (!is(nameRule, name)) {
    errors.name = `Use at most ${maxLengthOf(nameRule)} characters.`;
  }
  if (slug && !is(slugRule, slug)) {
    errors.slug = "Use lowercase letters, digits and single hyphens between segments.";
  }
  return errors;
}

export function checkOrgCreate(
  draft: OrgDraft,
): { ok: true; input: OrgCreate } | { ok: false; errors: OrgErrors } {
  const errors = validateFields(draft);
  if (errors.name || errors.slug) return { ok: false, errors };
  const slug = draft.slug.trim();
  return { ok: true, input: { name: draft.name.trim(), ...(slug ? { slug } : {}) } };
}

export function checkOrgUpdate(
  current: OrgSummary,
  draft: OrgDraft,
): { ok: true; input: OrgUpdate } | { ok: false; errors: OrgErrors; unchanged?: boolean } {
  const errors = validateFields(draft);
  if (errors.name || errors.slug) return { ok: false, errors };
  const name = draft.name.trim();
  const slug = draft.slug.trim();
  const currentSlug = current.slug ?? "";
  const input: OrgUpdate = { organization: current.id };
  if (name !== current.name) input.name = name;
  if (slug !== currentSlug) input.slug = slug || null;
  if (input.name === undefined && input.slug === undefined) {
    return { ok: false, errors: {}, unchanged: true };
  }
  return { ok: true, input };
}
