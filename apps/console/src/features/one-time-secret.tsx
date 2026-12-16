import { Check, Copy, KeyRound } from "lucide-react";
import type { ReactNode } from "react";
import { Button } from "@/ui/button";
import { control } from "@/ui/input";
import { useCopy } from "@/ui/use-copy";

/**
 * Shows a secret once, such as an invite code or an API token. The secret lives in the owning
 * view's state and nowhere else: never in the query or mutation cache, never in a log.
 */
export function OneTimeSecret(props: {
  /** What the secret is, as a label: "Invite code". */
  label: string;
  /** The word for it in sentences: "code". */
  noun: string;
  heading: string;
  secret: string;
  children: ReactNode;
  onDone: () => void;
}) {
  const { state, copy } = useCopy(props.secret);
  return (
    <section
      aria-label={props.label}
      className="grid gap-3 rounded-lg border-2 border-dashed border-brand/45 bg-brand-subtle p-5"
    >
      <h3 className="flex items-center gap-2 font-semibold tracking-tight">
        <KeyRound aria-hidden className="size-4 text-brand" />
        <span className="min-w-0 wrap-anywhere">{props.heading}</span>
      </h3>
      <p className="max-w-prose text-sm leading-relaxed text-muted-foreground">{props.children}</p>
      <div className="flex flex-wrap gap-2">
        <input
          readOnly
          value={props.secret}
          aria-label={props.label}
          autoComplete="off"
          spellCheck={false}
          className={`${control} h-8 flex-1 basis-64 px-2.5 font-mono text-[0.8125rem] tracking-wide`}
          onFocus={(event) => event.currentTarget.select()}
        />
        <Button onClick={copy}>
          {state === "copied" ? <Check aria-hidden /> : <Copy aria-hidden />}
          Copy {props.noun}
        </Button>
        <Button variant="secondary" onClick={props.onDone}>
          Done
        </Button>
      </div>
      {state === "copied" && (
        <p role="status" className="text-[0.8125rem] text-success">
          Copied.
        </p>
      )}
      {state === "failed" && (
        <p role="alert" className="text-[0.8125rem] text-destructive">
          Copying is blocked here. Select the {props.noun} and copy it yourself.
        </p>
      )}
    </section>
  );
}
