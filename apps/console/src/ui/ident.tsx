import { cn } from "./cn";
import { CopyButton } from "./copy-button";

/** An identifier in monospace with a button that copies it. */
export function Ident(props: { value: string; label?: string; className?: string }) {
  return (
    <span className={cn("inline-flex max-w-full items-center gap-0.5", props.className)}>
      <code className="ident text-muted-foreground">{props.value}</code>
      <CopyButton value={props.value} label={`Copy ${props.label ?? "id"} ${props.value}`} />
    </span>
  );
}
