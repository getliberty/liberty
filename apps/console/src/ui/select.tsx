import { ChevronDown } from "lucide-react";
import type { ComponentProps } from "react";
import { cn } from "./cn";
import { control } from "./input";

/**
 * A native select: options stay real `<option>`s, so a disabled role remains listed and
 * announced, and phones show their own picker.
 */
export function Select({ className, ...props }: ComponentProps<"select">) {
  return (
    <span className={cn("relative inline-flex w-full self-start", className)}>
      <select
        className={cn(control, "h-9 cursor-pointer appearance-none pr-8 pl-2.5 text-sm")}
        {...props}
      />
      <ChevronDown
        aria-hidden
        className="pointer-events-none absolute top-1/2 right-2.5 size-4 -translate-y-1/2 text-muted-foreground"
      />
    </span>
  );
}
