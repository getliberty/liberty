import { Search } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { buttonClass } from "@/ui/button";
import { cn } from "@/ui/cn";
import { CommandDialog } from "@/ui/command-dialog";
import { Kbd } from "@/ui/kbd";
import { useOnDemand } from "@/ui/use-on-demand";
import type { SectionFilter } from "./entries";
import { isPaletteShortcut, paletteKeyShortcuts, shortcutLabel } from "./shortcut";

const loadPalette = () => import("./palette-content");

/** Opens and closes the palette on ⌘K or Ctrl+K anywhere in the page. */
function useShortcut(open: boolean, toggle: () => void) {
  useEffect(() => {
    function listen(event: KeyboardEvent) {
      if (event.defaultPrevented || event.isComposing || event.repeat || !isPaletteShortcut(event))
        return;
      if (!open && document.querySelector('[role="alertdialog"], [role="dialog"], dialog[open]'))
        return;
      event.preventDefault();
      toggle();
    }
    document.addEventListener("keydown", listen);
    return () => document.removeEventListener("keydown", listen);
  }, [open, toggle]);
}

const toggled = (open: boolean) => !open;

/**
 * ⌘K or Ctrl+K anywhere in the signed-in console, or the search button in the top bar, opens a
 * palette that goes to any loaded project, dataset, organization or section, or runs a shell
 * action. `include` decides which sections it offers (every one by default).
 */
export function CommandPalette(props: { include?: SectionFilter }) {
  const [open, setOpen] = useState(false);
  const toggle = useCallback(() => setOpen(toggled), []);
  useShortcut(open, toggle);
  const loaded = useOnDemand(open, loadPalette);
  return (
    <>
      <button
        type="button"
        aria-haspopup="dialog"
        aria-keyshortcuts={paletteKeyShortcuts}
        onClick={() => setOpen(true)}
        className={cn(
          buttonClass({ variant: "ghost", size: "icon" }),
          "justify-start gap-2 text-[0.8125rem] border border-border bg-muted/50 px-0 font-normal text-muted-foreground max-sm:justify-center sm:w-56 sm:px-2.5",
        )}
      >
        <Search aria-hidden />
        <span className="max-sm:sr-only">Go to…</span>
        <Kbd aria-hidden className="ml-auto max-sm:hidden">
          {shortcutLabel(navigator.platform)}
        </Kbd>
      </button>
      <CommandDialog open={open} onOpenChange={setOpen} title="Go to or run">
        {loaded.kind === "ready" ? (
          <loaded.Content close={() => setOpen(false)} include={props.include} />
        ) : loaded.kind === "failed" ? (
          <p role="alert" className="px-3.5 py-6 text-sm text-destructive">
            The palette could not load. Reload the page to get the latest version.
          </p>
        ) : (
          <p role="status" className="px-3.5 py-3 text-sm text-muted-foreground">
            Loading…
          </p>
        )}
      </CommandDialog>
    </>
  );
}
