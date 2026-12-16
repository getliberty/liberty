import type { ReactNode } from "react";
import { cn } from "./cn";

/** A surface that groups one task, such as a form, with an optional heading and description. */
export function Card(props: {
  title?: ReactNode;
  description?: ReactNode;
  children: ReactNode;
  className?: string;
  /** The heading level in the page outline. */
  level?: "h2" | "h3";
}) {
  const Heading = props.level ?? "h2";
  return (
    <section
      className={cn("rounded-lg border border-border bg-card p-5 shadow-raised", props.className)}
    >
      {props.title && (
        <Heading className="text-[0.9375rem] font-semibold tracking-tight">{props.title}</Heading>
      )}
      {props.description && (
        <p className="mt-1 max-w-prose text-sm text-muted-foreground">{props.description}</p>
      )}
      <div className={props.title || props.description ? "mt-4" : undefined}>{props.children}</div>
    </section>
  );
}
