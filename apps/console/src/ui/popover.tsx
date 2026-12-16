import { Popover as Base } from "@base-ui/react/popover";
import type { ReactNode } from "react";
import { cn } from "./cn";
import { floating } from "./overlay";

export const Popover = Base.Root;
export const PopoverTrigger = Base.Trigger;
export const PopoverClose = Base.Close;

/** A panel anchored to its trigger: focus moves in, Escape and an outside click close it. */
export function PopoverContent(props: {
  title: string;
  children: ReactNode;
  align?: "start" | "center" | "end";
  className?: string;
}) {
  return (
    <Base.Portal>
      <Base.Positioner sideOffset={6} align={props.align ?? "end"} className="z-50">
        <Base.Popup
          className={cn(
            floating,
            "origin-(--transform-origin) p-1 transition-[opacity,scale] duration-100 data-ending-style:scale-95 data-ending-style:opacity-0 data-starting-style:scale-95 data-starting-style:opacity-0",
            props.className,
          )}
        >
          <Base.Title className="sr-only">{props.title}</Base.Title>
          {props.children}
        </Base.Popup>
      </Base.Positioner>
    </Base.Portal>
  );
}
