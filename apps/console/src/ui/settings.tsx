import { ChevronDown, Settings2 } from "lucide-react";
import type { ReactNode } from "react";

export function Settings({ title, children }: { title: string; children: ReactNode }) {
  return (
    <details className="group border-t border-border">
      <summary className="flex cursor-pointer list-none items-center gap-2 py-4 font-medium hover:text-primary [&::-webkit-details-marker]:hidden">
        <Settings2 aria-hidden className="size-4 text-muted-foreground" />
        {title}
        <ChevronDown
          aria-hidden
          className="ml-auto size-4 transition-transform group-open:rotate-180"
        />
      </summary>
      <div className="reveal grid min-w-0 gap-4">{children}</div>
    </details>
  );
}
