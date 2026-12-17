import { useState } from "react";
import { withRefusal } from "@/features/writes";
import { checkDraft, type HookDraft, type HookErrors, serverFields } from "./form";
import type { FieldsProps } from "./hook-fields";

/**
 * A webhook form's draft and its errors: the hints checked before sending, and a value the server
 * refused, shown under its field (a URL whose host is not allowed, say) or else with the form.
 */
export function useHookDraft(
  initial: HookDraft,
  write: { reset: () => void; error: Error | null },
) {
  const [draft, setDraft] = useState(initial);
  const [hints, setHints] = useState<HookErrors>({});
  const [done, setDone] = useState<string>();
  const shown = withRefusal(write.error, serverFields, hints);
  const fields: FieldsProps = {
    draft,
    errors: shown.errors,
    edit(change) {
      setDraft({ ...draft, ...change });
      setDone(undefined);
      // Any edit invalidates the reviewed plan and the refusal of the old values.
      write.reset();
    },
  };
  return {
    draft,
    fields,
    failure: shown.failure,
    /** Whether the draft passes the hints; shows those it fails. */
    checked() {
      const found = checkDraft(draft);
      setHints(found);
      return Object.keys(found).length === 0;
    },
    /** What the last applied write says, until the next edit. */
    done,
    /**
     * After a write applied: shows `message`, sets the draft to `next` (the blank draft unless
     * given; the typed secret is never kept) and lets the write go, so its variables, which hold
     * that secret, leave the mutation cache.
     */
    applied(message: string, next: HookDraft = initial) {
      setDraft({ ...next, secret: "", removeSecret: false });
      setDone(message);
      write.reset();
    },
  };
}
