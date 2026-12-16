import { Checkbox as Base } from "@base-ui/react/checkbox";
import { Check } from "lucide-react";
import { type ReactNode, useId } from "react";

/** A labelled checkbox on Base UI: role, checked state and keyboard come from the primitive. */
export function Checkbox(props: {
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
  children: ReactNode;
  invalid?: boolean;
}) {
  // The visible text names the checkbox: Base UI renders it as a span, which a label alone
  // does not name.
  const label = useId();
  return (
    // biome-ignore lint/a11y/noLabelWithoutControl: Base UI renders the checkbox's input inside.
    <label className="inline-flex cursor-pointer items-center gap-2.5 text-sm font-medium">
      <Base.Root
        checked={props.checked}
        onCheckedChange={(checked) => props.onCheckedChange(checked)}
        aria-invalid={props.invalid}
        aria-labelledby={label}
        className="flex size-4 shrink-0 items-center justify-center rounded-sm border border-input bg-card text-primary-foreground transition-colors duration-150 aria-invalid:border-destructive data-checked:border-primary data-checked:bg-primary"
      >
        <Base.Indicator className="flex data-unchecked:hidden">
          <Check className="size-3.5" strokeWidth={3} aria-hidden />
        </Base.Indicator>
      </Base.Root>
      <span id={label}>{props.children}</span>
    </label>
  );
}
