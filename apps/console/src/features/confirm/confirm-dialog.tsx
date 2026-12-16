import { type ReactNode, useState } from "react";
import type { ConsoleConfirmQuestion } from "@/generated/types.gen";
import { AlertDialog } from "@/ui/alert-dialog";
import { Button } from "@/ui/button";
import { TextField } from "@/ui/field";
import { FormStatus } from "@/ui/form-status";
import { confirmable } from "./confirm";

type ConfirmProps = {
  question: ConsoleConfirmQuestion;
  title: string;
  pending: boolean;
  message?: string;
  onConfirm: (typed: string) => void;
  onCancel: () => void;
};

/** The typed answer: the destructive button stays disabled until it matches the server's id. */
export function ConfirmForm(props: ConfirmProps) {
  const { question } = props;
  const [typed, setTyped] = useState("");
  return (
    <form
      className="grid gap-4"
      aria-busy={props.pending}
      onSubmit={(event) => {
        event.preventDefault();
        if (!props.pending && confirmable(question, typed)) props.onConfirm(typed);
      }}
    >
      <TextField
        label={`Type ${question.subject} to confirm`}
        code
        value={typed}
        disabled={props.pending}
        onValueChange={setTyped}
      />
      <FormStatus failure={props.message} />
      <div className="flex flex-wrap justify-end gap-2">
        <Button variant="secondary" disabled={props.pending} onClick={props.onCancel}>
          Cancel
        </Button>
        <Button
          type="submit"
          variant="destructive"
          disabled={props.pending || !confirmable(question, typed)}
        >
          {props.pending ? "Applying…" : props.title}
        </Button>
      </div>
    </form>
  );
}

/** Asks the person to type the id the server named before a destructive write runs. */
export function ConfirmDialog(props: ConfirmProps & { children: ReactNode }) {
  const { children, ...form } = props;
  return (
    <AlertDialog
      title={props.title}
      description={children}
      onCancel={() => {
        if (!props.pending) props.onCancel();
      }}
    >
      <ConfirmForm {...form} />
    </AlertDialog>
  );
}
