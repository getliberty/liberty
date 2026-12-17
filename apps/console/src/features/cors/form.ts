import { is } from "valibot";
import { fitsBytes, maxLengthOf } from "@/features/contract";
import type { CorsAdd } from "@/generated/types.gen";
import { vCorsAdd } from "@/generated/valibot.gen";

export type OriginDraft = { origin: string; allowCredentials: boolean };
export type OriginErrors = Partial<Record<keyof OriginDraft, string>>;
export type OriginCheck = { ok: true; input: CorsAdd } | { ok: false; errors: OriginErrors };

/** The form field each refused input field belongs to: `*` with credentials shows at the box. */
export const serverFields: Partial<Record<string, keyof OriginDraft>> = {
  origin: "origin",
  allow_credentials: "allowCredentials",
};

/**
 * Checks the origin's shape by the server's contract before any request. The server normalises
 * the origin and decides, whether it may send credentials included.
 */
export function checkOrigin(project: string, draft: OriginDraft): OriginCheck {
  const origin = draft.origin.trim();
  if (!origin) {
    return {
      ok: false,
      errors: { origin: "Enter an origin, such as https://studio.example.com." },
    };
  }
  if (!fitsBytes(vCorsAdd.entries.origin, origin)) {
    return {
      ok: false,
      errors: {
        origin: `Use at most ${maxLengthOf(vCorsAdd.entries.origin)} bytes for an origin.`,
      },
    };
  }
  if (!is(vCorsAdd.entries.origin, origin)) {
    return {
      ok: false,
      errors: { origin: "Use scheme://host or scheme://host:port, without a path or credentials." },
    };
  }
  return { ok: true, input: { project, origin, allow_credentials: draft.allowCredentials } };
}
