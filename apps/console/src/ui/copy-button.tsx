import { Check, Copy, CopyX } from "lucide-react";
import { IconButton } from "./button";
import { Tooltip } from "./tooltip";
import { useCopy } from "./use-copy";

export const copyIcons = { idle: Copy, copied: Check, failed: CopyX } as const;

/** Copies a value, such as an id, and says whether it worked. */
export function CopyButton(props: { value: string; label: string }) {
  const { state, copy } = useCopy(props.value);
  const Icon = copyIcons[state];
  const said = {
    idle: props.label,
    copied: "Copied",
    failed: "Copying is blocked here; select the text instead",
  }[state];
  return (
    <Tooltip content={said}>
      <IconButton size="icon-sm" aria-label={said} onClick={copy} className="text-muted-foreground">
        <Icon aria-hidden className={state === "copied" ? "text-success" : undefined} />
      </IconButton>
    </Tooltip>
  );
}
