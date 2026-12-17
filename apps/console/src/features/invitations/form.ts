import { is } from "valibot";
import { fitsBytes, maxLengthOf } from "@/features/contract";
import type { InviteCreate, RoleBuiltinRole } from "@/generated/types.gen";
import { vInviteCreate } from "@/generated/valibot.gen";

export type InviteDraft = { email: string; role: string };
export type InviteErrors = Partial<Record<keyof InviteDraft, string>>;
export type InviteCheck = { ok: true; input: InviteCreate } | { ok: false; errors: InviteErrors };

/** The server's rule for an invitee's address, from its contract. */
const address = vInviteCreate.entries.email;

/** The longest address the server stores, in UTF-8 bytes. */
export const maxEmailLength = maxLengthOf(address);

/** Server input fields mapped onto the form's fields for inline refusal placement. */
export const serverFields: Partial<Record<string, keyof InviteDraft>> = {
  email: "email",
  role: "role",
};

export function emailError(email: string, schema = address) {
  if (!email) return "Enter the invitee's email address.";
  if (!fitsBytes(schema, email))
    return `Use at most ${maxLengthOf(schema)} bytes for the email address.`;
  if (!is(schema, email)) return "Enter a valid email address, such as ada@example.com.";
  return undefined;
}

/**
 * Checks a draft before any request, by the server's contract: a valid `local@domain` email within
 * the server's UTF-8 byte limit and a role the project offers. The server decides again.
 */
export function checkInvite(
  project: string,
  draft: InviteDraft,
  roles: readonly RoleBuiltinRole[],
): InviteCheck {
  const email = draft.email.trim();
  const errors: InviteErrors = {};
  const invalid = emailError(email);
  if (invalid) errors.email = invalid;
  if (!roles.some(({ name }) => name === draft.role)) errors.role = "Choose a role.";
  if (errors.email || errors.role) return { ok: false, errors };
  return { ok: true, input: { project, email, role: draft.role } };
}
