import type { ReactNode } from "react";
import type { ConsoleAuditEvent } from "@/generated/types.gen";
import { Button } from "@/ui/button";
import { FormActions, FormStatus } from "@/ui/form-status";

function shown(value: unknown) {
  return typeof value === "string" ? value : JSON.stringify(value);
}

/** A dry run's audit row as plain text: what would change, before anything does. */
export function PlanSummary({ plan }: { plan: ConsoleAuditEvent }) {
  const after = Object.entries(plan.change?.after ?? {});
  return (
    <div
      aria-live="polite"
      className="grid gap-2 rounded-md border border-brand/25 bg-brand-subtle px-3.5 py-3 text-sm"
    >
      <p className="leading-relaxed">
        Nothing has changed yet. Sending runs <code>{plan.command}</code> on{" "}
        <code>{plan.target}</code>
        {plan.project && (
          <>
            {" "}
            in project <code>{plan.project}</code>
          </>
        )}
        .
      </p>
      {after.length > 0 && (
        <dl className="grid gap-1 text-[0.8125rem]">
          {after.map(([field, value]) => (
            <div key={field} className="flex gap-3">
              <dt className="min-w-24 text-muted-foreground">{field}</dt>
              <dd className="font-mono wrap-anywhere">{shown(value)}</dd>
            </div>
          ))}
        </dl>
      )}
    </div>
  );
}

/**
 * The way back from a review: `edit` returns to the draft once a plan is shown; `close` leaves the
 * form, at any time.
 */
export type ReviewBack = { edit: () => void } | { close: () => void };

/**
 * The end of a form whose write is reviewed first: the planned change, the outcome, and the submit
 * button, which asks for the plan (`review`) and then applies it (`apply`).
 */
export function ReviewedSubmit(props: {
  planned: ConsoleAuditEvent | undefined;
  pending: boolean;
  done?: ReactNode;
  failure?: ReactNode;
  review: string;
  apply: string;
  back: ReviewBack;
}) {
  const { planned, back } = props;
  return (
    <>
      {planned && <PlanSummary plan={planned} />}
      <FormStatus done={props.done} failure={props.failure} />
      <FormActions>
        <Button type="submit" disabled={props.pending}>
          {planned ? props.apply : props.review}
        </Button>
        {"close" in back ? (
          <Button variant="secondary" onClick={back.close}>
            Close
          </Button>
        ) : (
          planned && (
            <Button variant="secondary" onClick={back.edit}>
              Edit
            </Button>
          )
        )}
      </FormActions>
    </>
  );
}
