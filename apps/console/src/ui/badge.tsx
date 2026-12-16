import type { ReactNode } from "react";
import { cn } from "./cn";

const tones = {
  neutral: "border-border bg-muted text-muted-foreground",
  brand: "border-brand/25 bg-brand-subtle text-brand",
  success: "border-success/25 bg-success-subtle text-success",
  warning: "border-warning/30 bg-warning-subtle text-warning",
  destructive: "border-destructive/25 bg-destructive-subtle text-destructive",
} as const;

export type BadgeTone = keyof typeof tones;

/** A short status or kind: a role, a visibility, a warning about credentials. */
export function Badge(props: { tone?: BadgeTone; children: ReactNode; className?: string }) {
  const tone = props.tone ?? "neutral";
  return (
    <span
      data-tone={tone}
      className={cn(
        "inline-flex h-5 items-center gap-1 rounded-sm border px-1.5 text-xs font-medium whitespace-nowrap [&_svg]:size-3",
        tones[tone],
        props.className,
      )}
    >
      {props.children}
    </span>
  );
}
