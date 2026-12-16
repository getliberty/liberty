import type { ReactNode } from "react";
import { Alert } from "./alert";

/** A form's outcome under its fields: a success to note, or a failure to act on. */
export function FormStatus(props: { done?: ReactNode; failure?: ReactNode }) {
  return (
    <>
      {props.done && (
        <Alert tone="success" role="status">
          {props.done}
        </Alert>
      )}
      {props.failure && (
        <Alert tone="destructive" role="alert">
          {props.failure}
        </Alert>
      )}
    </>
  );
}

/** A form's buttons, in one row. */
export function FormActions(props: { children: ReactNode }) {
  return <div className="flex flex-wrap gap-2">{props.children}</div>;
}
