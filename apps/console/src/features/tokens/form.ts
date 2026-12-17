import { is } from "valibot";
import { maxLengthOf } from "@/features/contract";
import type { RoleBuiltinRole, TokenCreate } from "@/generated/types.gen";
import { vTokenCreate } from "@/generated/valibot.gen";

/** `expires` is a calendar day (`YYYY-MM-DD`) or empty for a token that never expires. */
export type TokenDraft = { label: string; role: string; expires: string };
export type TokenErrors = Partial<Record<keyof TokenDraft, string>>;
export type TokenCheck = { ok: true; input: TokenCreate } | { ok: false; errors: TokenErrors };

export const serverFields: Partial<Record<string, keyof TokenDraft>> = {
  label: "label",
  roles: "role",
  expires_at: "expires",
};

const calendarDay = /^\d{4}-\d{2}-\d{2}$/;

/** The roles a token may hold, as the server lists them. Your own role still caps the choice. */
export function tokenRoles(roles: readonly RoleBuiltinRole[]) {
  return roles.filter(({ appliesToRobots }) => appliesToRobots);
}

/** When a token chosen to expire on `day` stops working: the start of that day, in UTC. */
export function expiryOf(day: string) {
  return `${day}T00:00:00Z`;
}

/**
 * Checks a draft before any request: a label, a role tokens may hold and, if given, an expiry
 * after `now`. The server decides.
 */
export function checkToken(
  project: string,
  draft: TokenDraft,
  roles: readonly RoleBuiltinRole[],
  now: Date,
): TokenCheck {
  const label = draft.label.trim();
  const errors: TokenErrors = {};
  if (!label) errors.label = "Enter a label, such as Deploy preview.";
  else if (!is(vTokenCreate.entries.label, label)) {
    errors.label = `Use at most ${maxLengthOf(vTokenCreate.entries.label)} characters.`;
  }
  if (!tokenRoles(roles).some(({ name }) => name === draft.role)) errors.role = "Choose a role.";
  const expires = draft.expires ? expiryOf(draft.expires) : undefined;
  if (expires && (!calendarDay.test(draft.expires) || !(Date.parse(expires) > now.getTime()))) {
    errors.expires = "Choose a day after today, or leave it empty.";
  }
  if (errors.label || errors.role || errors.expires) return { ok: false, errors };
  const input: TokenCreate = { project, label, roles: [draft.role] };
  return { ok: true, input: expires ? { ...input, expires_at: expires } : input };
}
