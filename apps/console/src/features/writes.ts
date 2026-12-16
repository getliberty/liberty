import type { QueryClient, UseMutationOptions } from "@tanstack/react-query";
import { ConsoleError, ConsoleRefused, diagnostic } from "@/app/session";
import { rateLimited } from "@/app/transport";
import type { ConsoleAuditEvent } from "@/generated/types.gen";

/** The reads each kind of write can change, by generated query id. */
export const changes = {
  organizations: ["orgList", "orgGet", "principalMe"],
  projects: ["projectList", "projectGet", "projectOverview", "principalMe"],
  projectPolicy: ["projectGet", "projectOverview"],
  // Who belongs, who is invited and who asked; your own roles may be among them.
  membership: ["memberList", "inviteList", "accessRequestList", "projectOverview", "principalMe"],
  organizationMembers: ["orgMemberList", "principalMe"],
  accounts: ["userList", "memberList", "orgMemberList", "principalMe"],
  invitations: [],
  datasets: ["datasetList", "projectOverview"],
  cors: ["corsList"],
  tokens: ["tokenList", "projectOverview"],
  // Disabling or deleting a webhook cancels its queued messages.
  hooks: ["hookList", "hookMessages", "hookAttempts", "projectOverview"],
} as const;
export type Changes = (typeof changes)[keyof typeof changes];

/** Rereads what a write changed, and the activity log, which every write extends. */
export function invalidateAfterWrite(queryClient: QueryClient, changed: Changes) {
  const affected = new Set<string>([...changed, "auditList"]);
  return queryClient.invalidateQueries({
    predicate: ({ queryKey: [key] }) =>
      typeof key === "object" && key !== null && "_id" in key && affected.has(String(key._id)),
  });
}

/** A write's dry run: the audit row it would add, before anything changes. */
export type Planned = { kind: "planned"; plan: ConsoleAuditEvent };

/** A reviewed write's request: its input, sent as a dry run first. */
export type ReviewRequest<I> = { input: I; dryRun: boolean };

/** What a reviewed write's endpoint answers: a dry run's plan, or the applied result. */
export type Reviewed<R> = { plan: ConsoleAuditEvent } | { result: R };

/**
 * A write that runs twice: a dry run answers the planned audit row, then it applies. `applied`
 * makes the outcome of the result (handing on a one-time secret first, if any) before the reads
 * the write changed are reread.
 */
export function reviewedMutation<B, R, O>(
  queryClient: QueryClient,
  changed: Changes,
  send: (body: B) => Promise<Reviewed<R>>,
  applied: (result: R) => O,
): UseMutationOptions<Planned | O, Error, B> {
  return {
    mutationFn: async (body) => {
      const answer = await send(body);
      if ("plan" in answer) return { kind: "planned", plan: answer.plan };
      const outcome = applied(answer.result);
      await invalidateAfterWrite(queryClient, changed);
      return outcome;
    },
  };
}

/** The plan a reviewed write last answered: shown, then applied by the next submit. */
export function plannedOf(outcome: { kind: string; plan?: ConsoleAuditEvent } | undefined) {
  return outcome?.kind === "planned" ? outcome.plan : undefined;
}

/**
 * Validate a form draft and run its reviewed mutation: dry run first, then apply once planned.
 * Calls `onApplied` only when the mutation resolves with an outcome other than `"planned"`.
 */
export function submitReviewed<I, F extends string, O extends { kind: string }>(
  check: { ok: true; input: I } | { ok: false; errors: Partial<Record<F, string>> },
  setErrors: (errors: Partial<Record<F, string>>) => void,
  planned: unknown,
  mutate: (request: ReviewRequest<I>, callbacks?: { onSuccess?: (outcome: O) => void }) => void,
  onApplied?: (outcome: O) => void,
) {
  setErrors(check.ok ? {} : check.errors);
  if (!check.ok) return;
  mutate(
    { input: check.input, dryRun: !planned },
    onApplied
      ? { onSuccess: (outcome) => outcome.kind !== "planned" && onApplied(outcome) }
      : undefined,
  );
}

export const staleConfirmation = "This changed since you confirmed; review it again.";

/**
 * The form field a refused value belongs to: the input field the server named, through `fields`
 * (input field to form field). Undefined when it named none, or one the form does not show.
 */
function refusedField<F extends string>(
  error: unknown,
  fields: Partial<Record<string, F>>,
): F | undefined {
  if (!(error instanceof ConsoleRefused) || "confirmation" in error.answer) return undefined;
  const field = error.answer.code === "invalid" ? error.answer.field : undefined;
  return field == null ? undefined : fields[field];
}

/**
 * What a form shows for its last write: its own `hints`, with a value the server refused under
 * that value's field (in the server's words), or else the refusal with the form as `failure`.
 */
export function withRefusal<F extends string>(
  error: unknown,
  fields: Partial<Record<string, F>>,
  hints: Partial<Record<F, string>>,
): { errors: Partial<Record<F, string>>; failure?: string } {
  if (error == null) return { errors: hints };
  const field = refusedField(error, fields);
  const message = writeMessage(error);
  return field ? { errors: { ...hints, [field]: message } } : { errors: hints, failure: message };
}

/** What a person sees when a write did not run. Session loss is handled by the session itself. */
export function writeMessage(error: unknown) {
  if (error instanceof ConsoleRefused) {
    const { answer } = error;
    if ("confirmation" in answer) return "This change needs confirmation.";
    return answer.code === "confirmationStale" ? staleConfirmation : answer.message;
  }
  if (!(error instanceof ConsoleError)) return "The change could not be sent. Try again.";
  switch (error.status) {
    case 400:
      return "The server refused these values. Check them and try again.";
    case 404:
      return "Not found or not permitted.";
    case 429:
      return rateLimited;
    case 401:
    case 403:
      return "Console access is no longer available.";
    default:
      return diagnostic("The change could not be saved. Try again.", error);
  }
}
