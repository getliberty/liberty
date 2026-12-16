import { type UseMutationOptions, useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { staleConfirmation } from "@/features/writes";
import type { ConsoleConfirmQuestion } from "@/generated/types.gen";
import { answer, type Confirmed, type ConfirmOutcome } from "./confirm";

/** The question, notice and actions of one destructive write in a row. */
export function useConfirmed<R extends Confirmed>(
  options: UseMutationOptions<ConfirmOutcome, Error, R>,
) {
  const mutation = useMutation(options);
  const [question, setQuestion] = useState<ConsoleConfirmQuestion>();
  const [notice, setNotice] = useState<string>();

  function settle(outcome: ConfirmOutcome) {
    setNotice(undefined);
    if (outcome.kind === "confirm") return setQuestion(outcome.question);
    setQuestion(undefined);
    if (outcome.kind === "stale") setNotice(staleConfirmation);
    if (outcome.kind === "refused") setNotice(outcome.message);
  }

  return {
    mutation,
    question,
    notice,
    ask: (request: R) => mutation.mutate(request, { onSuccess: settle }),
    answer: (request: R, asked: ConsoleConfirmQuestion, typed: string) =>
      mutation.mutate({ ...request, confirm: answer(asked, typed) }, { onSuccess: settle }),
    cancel: () => setQuestion(undefined),
  };
}
