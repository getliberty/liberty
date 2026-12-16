import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";

/** What an empty list means and, when there is one, the next thing to do. */
export function EmptyState(props: { icon: LucideIcon; title: string; children?: ReactNode }) {
  const { icon: Icon } = props;
  return (
    <div className="grid justify-items-center gap-2 rounded-lg border border-dashed border-border px-6 py-10 text-center">
      <span className="flex size-9 items-center justify-center rounded-full bg-muted text-muted-foreground">
        <Icon aria-hidden className="size-4.5" />
      </span>
      <p className="font-medium">{props.title}</p>
      {props.children && (
        <div className="max-w-sm text-sm text-muted-foreground">{props.children}</div>
      )}
    </div>
  );
}
