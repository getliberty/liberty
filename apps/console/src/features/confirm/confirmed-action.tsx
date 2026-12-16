import type { UseMutationOptions } from "@tanstack/react-query";
import { type LucideIcon, Trash } from "lucide-react";
import type { ReactNode } from "react";
import { writeMessage } from "@/features/writes";
import type { ConsoleConfirmQuestion } from "@/generated/types.gen";
import { Button } from "@/ui/button";
import { Card } from "@/ui/card";
import { FormStatus } from "@/ui/form-status";
import type { Confirmed, ConfirmOutcome } from "./confirm";
import { ConfirmDialog } from "./confirm-dialog";
import { useConfirmed } from "./use-confirmed";

/** A destructive write on one record, and the words it is asked and confirmed with. */
export type ConfirmedActionProps<R extends Confirmed> = {
  mutation: UseMutationOptions<ConfirmOutcome, Error, R>;
  target: R;
  /** The button's words, such as "Delete". */
  label: string;
  icon: LucideIcon;
  /** The confirmation's title, such as "Delete token". */
  title: string;
  /** What the write means, shown with the server's question. */
  consequence: (question: ConsoleConfirmQuestion) => ReactNode;
};

/**
 * A destructive write on one record, in parts its surface places: the button, the refusal or
 * failure to show near it, and the server's question answered with the typed id.
 */
export function useConfirmedAction<R extends Confirmed>(props: ConfirmedActionProps<R>) {
  const action = useConfirmed(props.mutation);
  const { question } = action;
  const failure =
    action.notice ?? (action.mutation.error ? writeMessage(action.mutation.error) : undefined);
  const Icon = props.icon;
  const button = (
    <Button
      variant="destructive-ghost"
      size="sm"
      className="justify-self-start"
      disabled={action.mutation.isPending}
      onClick={() => action.ask(props.target)}
    >
      <Icon aria-hidden />
      {props.label}
    </Button>
  );
  const dialog = question && (
    <ConfirmDialog
      question={question}
      title={props.title}
      pending={action.mutation.isPending}
      message={failure}
      onCancel={action.cancel}
      onConfirm={(typed) => action.answer(props.target, question, typed)}
    >
      {props.consequence(question)}
    </ConfirmDialog>
  );
  return { button, failure, dialog };
}

/** A destructive write on one record: its button, then its refusal or failure, then its question. */
export function ConfirmedAction<R extends Confirmed>(props: ConfirmedActionProps<R>) {
  const { button, failure, dialog } = useConfirmedAction(props);
  return (
    <>
      {button}
      <FormStatus failure={failure} />
      {dialog}
    </>
  );
}

/** A danger-zone card that confirms deletion with a typed subject and navigates on completion. */
export function DeleteResourceCard<R extends Confirmed>(props: {
  title: string;
  description: string;
  className?: string;
  mutation: UseMutationOptions<ConfirmOutcome, Error, R>;
  target: R;
  label: string;
  onDeleted: () => void;
  consequence: (question: ConsoleConfirmQuestion) => ReactNode;
}) {
  const { mutation } = props;
  return (
    <Card title={props.title} description={props.description} className={props.className}>
      <div className="grid gap-3">
        <ConfirmedAction
          mutation={{
            ...mutation,
            onSuccess: async (outcome, variables, result, context) => {
              await mutation.onSuccess?.(outcome, variables, result, context);
              if (outcome.kind === "done") props.onDeleted();
            },
          }}
          target={props.target}
          label={props.label}
          icon={Trash}
          title={props.title}
          consequence={props.consequence}
        />
      </div>
    </Card>
  );
}
