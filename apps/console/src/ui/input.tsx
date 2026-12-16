import type { ComponentProps } from "react";
import { cn } from "./cn";

/** The shared edge, focus ring and invalid state of every text-like control. */
export const control =
  "w-full min-w-0 pointer-coarse:text-base rounded-lg border border-input bg-card text-foreground shadow-raised transition-[border-color,box-shadow] duration-150 outline-none placeholder:text-muted-foreground/80 focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/25 disabled:cursor-not-allowed disabled:opacity-55 aria-invalid:border-destructive aria-invalid:ring-destructive/20";

export function Input({ className, ...props }: ComponentProps<"input">) {
  return <input className={cn(control, "h-9 px-2.5 text-sm", className)} {...props} />;
}
