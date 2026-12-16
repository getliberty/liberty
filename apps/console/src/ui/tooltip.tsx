import { Tooltip as Base } from "@base-ui/react/tooltip";
import type { ReactElement, ReactNode } from "react";
import { cn } from "./cn";
import { floating } from "./overlay";

/** Shares the hover delay between tooltips: render once around the app. */
export const TooltipProvider = Base.Provider;

/**
 * A short hint on hover and keyboard focus. `children` is the trigger element; it must be
 * focusable and keep its own accessible name: the tooltip only adds detail.
 */
export function Tooltip(props: { side?: "right"; content: ReactNode; children: ReactElement }) {
  return (
    <Base.Root>
      <Base.Trigger render={props.children} />
      <Base.Portal>
        <Base.Positioner side={props.side} sideOffset={6} className="z-50">
          <Base.Popup
            className={cn(
              floating,
              "px-2 py-1 text-xs transition-opacity duration-100 data-ending-style:opacity-0 data-starting-style:opacity-0",
            )}
          >
            {props.content}
          </Base.Popup>
        </Base.Positioner>
      </Base.Portal>
    </Base.Root>
  );
}
