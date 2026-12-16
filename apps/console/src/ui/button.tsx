import type { ComponentProps } from "react";
import { cn } from "./cn";

const variants = {
  primary: "bg-primary text-primary-foreground shadow-raised hover:not-disabled:bg-primary-hover",
  secondary:
    "border border-border bg-card text-foreground shadow-raised hover:not-disabled:bg-accent",
  ghost: "text-foreground hover:not-disabled:bg-accent",
  /** The final, irreversible step: only inside a confirmation. */
  destructive:
    "bg-destructive text-destructive-foreground shadow-raised hover:not-disabled:bg-destructive/90",
  /** A step towards a destructive change, which still asks first. */
  "destructive-ghost": "text-destructive hover:not-disabled:bg-destructive-subtle",
} as const;

const sizes = {
  sm: "h-7 gap-1.5 px-2.5 text-[0.8125rem]",
  md: "h-9 gap-1.5 px-3.5 text-[0.8125rem]",
  icon: "size-8",
  "icon-sm": "size-7",
} as const;

export type ButtonVariant = keyof typeof variants;

type ButtonStyle = { variant?: ButtonVariant; size?: keyof typeof sizes };
type ButtonProps = ComponentProps<"button"> & ButtonStyle;

/** The classes of a button, for a primitive's trigger that renders its own `<button>`. */
export function buttonClass({ variant = "primary", size = "md" }: ButtonStyle = {}) {
  return cn(
    "inline-flex shrink-0 cursor-pointer items-center justify-center rounded-lg font-medium whitespace-nowrap transition-[color,background-color,border-color,scale] duration-120 ease-out active:not-disabled:scale-[0.98] select-none disabled:cursor-not-allowed disabled:opacity-55 [&_svg]:size-4 [&_svg]:shrink-0",
    variants[variant],
    sizes[size],
  );
}

/** A button: `type="button"` unless it submits. The variant is exposed as `data-variant`. */
export function Button({ variant = "primary", size, className, ...props }: ButtonProps) {
  return (
    <button
      type="button"
      data-variant={variant}
      className={cn(buttonClass({ variant, size }), className)}
      {...props}
    />
  );
}

/** An icon-only button: its label is required, because the icon says nothing to a screen reader. */
export function IconButton(props: ButtonProps & { "aria-label": string }) {
  return <Button variant="ghost" size="icon" {...props} />;
}
