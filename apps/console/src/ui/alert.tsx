import { CircleCheck, CircleExclamationPoint, Info, TriangleExclamationPoint } from "lucide-react";
import type { AriaRole, ReactNode } from "react";
import { cn } from "./cn";

const tones = {
  info: { className: "border-border bg-muted/60 text-foreground", Icon: Info },
  success: { className: "border-success/30 bg-success-subtle text-foreground", Icon: CircleCheck },
  warning: {
    className: "border-warning/35 bg-warning-subtle text-foreground",
    Icon: TriangleExclamationPoint,
  },
  destructive: {
    className: "border-destructive/30 bg-destructive-subtle text-foreground",
    Icon: CircleExclamationPoint,
  },
} as const;

const iconTones = {
  info: "text-muted-foreground",
  success: "text-success",
  warning: "text-warning",
  destructive: "text-destructive",
} as const;

/**
 * An inline message: a failed write, a refusal, a consequence to weigh. `role` says how
 * assistive tech announces it: `alert` for failures, `status` for outcomes, `note` for advice.
 */
export function Alert(props: {
  tone: keyof typeof tones;
  role: Extract<AriaRole, "alert" | "status" | "note">;
  title?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  const { className, Icon } = tones[props.tone];
  return (
    <div
      role={props.role}
      data-tone={props.tone}
      className={cn(
        "flex gap-2.5 rounded-md border px-3 py-2.5 text-sm",
        className,
        props.className,
      )}
    >
      <Icon aria-hidden className={cn("mt-px size-4 shrink-0", iconTones[props.tone])} />
      <div className="grid min-w-0 gap-0.5 leading-relaxed">
        {props.title && <p className="font-medium">{props.title}</p>}
        <div className="wrap-anywhere">{props.children}</div>
      </div>
    </div>
  );
}
