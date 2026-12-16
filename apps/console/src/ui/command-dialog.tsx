import { Dialog } from "@base-ui/react/dialog";
import type { ReactNode } from "react";
import { cn } from "./cn";
import { backdrop, floating, modalMotion } from "./overlay";

/**
 * The modal around a `Command` (`command.tsx`): it traps focus, closes on Escape or a click
 * outside and returns focus to where it was. Kept apart from the Autocomplete parts so a shell
 * can carry the dialog and load the search only when it opens.
 */
export function CommandDialog(props: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  children: ReactNode;
}) {
  return (
    <Dialog.Root open={props.open} onOpenChange={props.onOpenChange}>
      <Dialog.Portal>
        <Dialog.Backdrop className={backdrop} />
        <Dialog.Popup
          className={cn(
            floating,
            modalMotion,
            "fixed inset-x-0 top-[12vh] z-50 mx-auto flex max-h-[min(30rem,76vh)] w-xl max-w-[calc(100vw-1.5rem)] flex-col overflow-hidden",
          )}
        >
          <Dialog.Title className="sr-only">{props.title}</Dialog.Title>
          {props.children}
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
