/** The backdrop and the popup motion every modal shares: a fade, and a slight lift on entry. */
export const backdrop =
  "fixed inset-0 z-50 min-h-dvh bg-overlay transition-opacity duration-150 data-ending-style:opacity-0 data-starting-style:opacity-0";

export const modalMotion =
  "transition-[opacity,translate,scale] duration-150 ease-out data-ending-style:opacity-0 data-starting-style:translate-y-1 data-starting-style:scale-[0.98] data-starting-style:opacity-0";

/** The surface of a floating panel: menus, tooltips and modals. */
export const floating =
  "rounded-lg border border-border bg-popover text-popover-foreground shadow-popover outline-none";
