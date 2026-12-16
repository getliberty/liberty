import type { QueryClient, UseMutationOptions } from "@tanstack/react-query";
import { ConsoleRefused } from "@/app/session";
import { type Changes, invalidateAfterWrite } from "@/features/writes";
import type { ConsoleConfirmAnswer, ConsoleConfirmQuestion } from "@/generated/types.gen";

/** What a destructive command answered: done, a question to ask, a stale answer or a refusal. */
export type ConfirmOutcome =
  | { kind: "done" }
  | { kind: "confirm"; question: ConsoleConfirmQuestion }
  | { kind: "stale" }
  | { kind: "refused"; message: string };
export type Confirmed = { confirm?: ConsoleConfirmAnswer };

/** Runs a destructive command: the server asks first, and only the typed id answers it. */
export async function askingFirst(send: () => Promise<unknown>): Promise<ConfirmOutcome> {
  try {
    await send();
    return { kind: "done" };
  } catch (error) {
    if (!(error instanceof ConsoleRefused)) throw error;
    const { answer } = error;
    if ("confirmation" in answer) return { kind: "confirm", question: answer.confirmation };
    if (answer.code === "confirmationStale") return { kind: "stale" };
    return { kind: "refused", message: answer.message };
  }
}

export function confirmable(question: ConsoleConfirmQuestion, typed: string) {
  return typed.trim() === question.subject;
}

export function answer(question: ConsoleConfirmQuestion, typed: string): ConsoleConfirmAnswer {
  return { subject: typed.trim(), identity: question.identity };
}

/** A destructive write as a mutation; `send` posts the request with its confirmation, if any. */
export function confirmedMutation<R extends Confirmed>(
  queryClient: QueryClient,
  changed: Changes,
  send: (request: R) => Promise<unknown>,
): UseMutationOptions<ConfirmOutcome, Error, R> {
  return {
    mutationFn: (request) => askingFirst(() => send(request)),
    // A stale answer means the row moved: reread it so the person reviews what is there now.
    onSuccess: async ({ kind }) => {
      if (kind === "done" || kind === "stale") await invalidateAfterWrite(queryClient, changed);
    },
  };
}
