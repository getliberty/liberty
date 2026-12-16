import { type ComponentProps, type ReactNode, useId } from "react";
import { cn } from "./cn";
import { Input } from "./input";

/** What a field passes to its control: its id, its description and whether it is invalid. */
export type FieldControl = { id: string; "aria-describedby"?: string; "aria-invalid": boolean };

const caption = "text-[0.8125rem] font-medium";
const layout = "grid min-w-0 content-start items-start gap-1.5 wrap-anywhere";

export function FieldError({ id, error }: { id?: string; error?: string }) {
  return error ? (
    <span id={id} role="alert" className="text-[0.8125rem] text-destructive">
      {error}
    </span>
  ) : null;
}

/** One accessible error for a set of related controls. */
export function FieldGroup(props: {
  label: string;
  error?: string;
  srOnlyLabel?: boolean;
  title?: string;
  className?: string;
  children: ReactNode;
}) {
  const id = useId();
  return (
    <fieldset
      className={cn(props.className ?? layout)}
      title={props.title}
      aria-describedby={props.error ? id : undefined}
    >
      <legend className={props.srOnlyLabel ? "sr-only" : cn(caption, "mb-1.5")}>
        {props.label}
      </legend>
      {props.children}
      <FieldError id={id} error={props.error} />
    </fieldset>
  );
}

/** Pair controls only when their parent has room, including inside a detail sheet. */
export function FieldRow({ children }: { children: ReactNode }) {
  return (
    <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,13rem),1fr))] gap-4">
      {children}
    </div>
  );
}

/** A label, its control, an optional hint and the field's error, linked for assistive tech. */
export function Field(props: {
  label: ReactNode;
  hint?: ReactNode;
  error?: string;
  children: (control: FieldControl) => ReactNode;
}) {
  const id = useId();
  const hint = props.hint ? `${id}-hint` : undefined;
  const error = props.error ? `${id}-error` : undefined;
  const described = [error, hint].filter(Boolean).join(" ") || undefined;
  return (
    <div className={layout}>
      <label htmlFor={id} className={caption}>
        {props.label}
      </label>
      {props.children({ id, "aria-describedby": described, "aria-invalid": Boolean(props.error) })}
      <FieldError id={error} error={props.error} />
      {props.hint && (
        <span id={hint} className="text-[0.8125rem] text-muted-foreground">
          {props.hint}
        </span>
      )}
    </div>
  );
}

type TextFieldProps = Omit<
  ComponentProps<"input">,
  "value" | "onChange" | "id" | "aria-describedby" | "aria-invalid"
> & {
  label: ReactNode;
  hint?: ReactNode;
  error?: string;
  value: string;
  onValueChange: (value: string) => void;
  /** An identifier, URL or GROQ: monospace and never spell-checked. */
  code?: boolean;
};

/**
 * A labelled one-line text field bound to a draft value. Autocomplete is off unless asked for: a
 * console field names a record, not the person filling it in.
 */
export function TextField(props: TextFieldProps) {
  const { label, hint, error, onValueChange, code, className, ...input } = props;
  return (
    <Field label={label} hint={hint} error={error}>
      {(control) => (
        <Input
          {...control}
          autoComplete="off"
          spellCheck={code ? false : undefined}
          {...input}
          className={cn(code && "font-mono", className)}
          onChange={(event) => onValueChange(event.currentTarget.value)}
        />
      )}
    </Field>
  );
}
