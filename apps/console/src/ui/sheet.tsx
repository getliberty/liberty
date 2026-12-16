import { Dialog as Base } from "@base-ui/react/dialog";
import type { ReactNode } from "react";
import { cn } from "./cn";
import { backdrop } from "./overlay";

/** Where a sheet comes from and what surface it is. */
const sides = {
  /** The navigation on narrow screens, in the sidebar's colours. */
  left: "left-0 w-72 max-w-[85vw] border-r border-sidebar-border bg-sidebar data-ending-style:-translate-x-4 data-starting-style:-translate-x-4",
  /** A record's detail on narrow screens, on the page's surface. */
  right:
    "right-0 w-[34rem] max-w-[92vw] border-l border-border bg-card data-ending-style:translate-x-4 data-starting-style:translate-x-4",
} as const;

type SheetProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  side?: keyof typeof sides;
  children: ReactNode;
};

/** A sheet that slides in from one edge: the navigation (left) or a record's detail (right). */
export function Sheet(props: SheetProps) {
  return (
    <Base.Root open={props.open} onOpenChange={props.onOpenChange}>
      <Base.Portal>
        <Base.Backdrop className={backdrop} />
        <Base.Popup
          aria-label={props.title}
          className={cn(
            "transition-[opacity,translate] duration-180 ease-out data-ending-style:opacity-0 data-ending-style:duration-120 data-starting-style:opacity-0",
            "fixed inset-y-0 z-50 flex flex-col shadow-popover outline-none",
            sides[props.side ?? "left"],
          )}
        >
          {props.children}
        </Base.Popup>
      </Base.Portal>
    </Base.Root>
  );
}
