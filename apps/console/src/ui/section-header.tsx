import { useIsMutating } from "@tanstack/react-query";
import { Plus } from "lucide-react";
import { type ReactNode, useId, useState } from "react";
import { Button } from "./button";
import { Card } from "./card";

type Heading = { title: string; description?: ReactNode; actions?: ReactNode };
type Creation = { label: string; description: string; form: ReactNode };

/** A section's heading with optional actions and an inline creation form. */
export function SectionHeader({ create, ...heading }: Heading & { create?: Creation }) {
  const creation = useCreation(create);
  if (!create) return <HeadingRow {...heading} />;
  return (
    <>
      <HeadingRow
        {...heading}
        actions={
          <>
            {heading.actions}
            {creation.trigger}
          </>
        }
      />
      {creation.panel}
    </>
  );
}

/** Keep drafts and reviews mounted on hide. Wait for writes to settle so a refusal stays visible. */
export function useCreation(create?: Creation) {
  const panel = useId();
  const [state, setState] = useState<"initial" | "open" | "hidden">("initial");
  const open = state === "open";
  const writing = useIsMutating() > 0;
  if (!create) return {};
  return {
    trigger: (
      <Button
        variant={open ? "secondary" : "primary"}
        aria-expanded={open}
        aria-controls={panel}
        disabled={open && writing}
        onClick={() => setState(open ? "hidden" : "open")}
      >
        {!open && <Plus aria-hidden />}
        {open ? "Hide form" : create.label}
      </Button>
    ),
    panel: (
      <div id={panel} hidden={!open} className="reveal mb-5">
        {state !== "initial" && (
          <Card title={create.label} level="h3" description={create.description}>
            {create.form}
          </Card>
        )}
      </div>
    ),
  };
}

function HeadingRow(props: Heading) {
  return (
    <div className="mb-4 flex flex-wrap items-start justify-between gap-3">
      <div className="grid min-h-9 min-w-0 max-w-prose flex-1 basis-36 content-center gap-1">
        <h2 className="text-base font-semibold tracking-tight">{props.title}</h2>
        {props.description && (
          <p className="text-sm leading-relaxed text-muted-foreground">{props.description}</p>
        )}
      </div>
      {props.actions && <div className="flex flex-wrap gap-2">{props.actions}</div>}
    </div>
  );
}
