import { AlertDialog as Base } from "@base-ui/react/alert-dialog";
import type { ReactNode } from "react";
import { cn } from "./cn";
import { backdrop, floating, modalMotion } from "./overlay";

type AlertDialogProps = {
  title: ReactNode;
  description: ReactNode;
  children: ReactNode;
  onCancel: () => void;
};

/**
 * A modal that needs an answer before anything else happens. It is open while mounted: the
 * owner mounts it to ask and unmounts it once answered. Escape or the backdrop cancels.
 */
export function AlertDialog(props: AlertDialogProps) {
  return (
    <Base.Root open onOpenChange={(open) => open || props.onCancel()}>
      <Base.Portal>
        <Base.Backdrop className={backdrop} />
        <Base.Popup
          className={cn(
            floating,
            modalMotion,
            // Centred by margins, not transforms, so the entry motion owns translate.
            "fixed inset-0 z-50 m-auto grid h-fit max-h-[calc(100dvh-2rem)] overflow-y-auto w-md max-w-[calc(100vw-2rem)] gap-4 p-5",
          )}
        >
          <Base.Title className="text-base font-semibold tracking-tight wrap-anywhere">
            {props.title}
          </Base.Title>
          <Base.Description className="text-sm leading-relaxed text-muted-foreground">
            {props.description}
          </Base.Description>
          {props.children}
        </Base.Popup>
      </Base.Portal>
    </Base.Root>
  );
}
