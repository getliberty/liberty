import { createLink } from "@tanstack/react-router";
import { Lock } from "lucide-react";
import {
  type ComponentProps,
  createContext,
  type ReactElement,
  type ReactNode,
  useContext,
  useId,
} from "react";
import { type ReadAccess, roleNeeded } from "@/features/me/access";
import { cn } from "@/ui/cn";
import { Tooltip } from "@/ui/tooltip";

export const CompactNavigation = createContext(false);

const entry =
  "flex h-10 min-w-0 items-center gap-2.5 rounded-lg px-2.5 text-[0.8125rem] lg:h-8.5 [&_svg]:size-4 [&_svg]:shrink-0 [&_svg]:stroke-[1.75]";

/** A sidebar entry. The router marks the current one `aria-current="page"`. */
function SidebarAnchor({ className, ...props }: ComponentProps<"a">) {
  const compact = useContext(CompactNavigation);
  const link = (
    <a
      className={cn(
        entry,
        "text-sidebar-foreground transition-colors duration-150 hover:bg-accent aria-[current=page]:bg-brand-subtle aria-[current=page]:font-semibold aria-[current=page]:text-primary [&:not([aria-current])_svg]:text-muted-foreground",
        className,
      )}
      {...props}
    />
  );
  return compact ? (
    <Tooltip side="right" content={<RailHint>{props.children}</RailHint>}>
      {link}
    </Tooltip>
  ) : (
    link
  );
}

function RailHint({ children }: { children: ReactNode }) {
  return <span className="[&_svg]:hidden">{children}</span>;
}

export const NavLink = createLink(SidebarAnchor);

/**
 * A place your roles do not open: still listed, so you can find it and learn which role opens
 * it (on hover, on focus and for assistive tech), but not a link. `aria-disabled` keeps it
 * focusable, which `disabled` would not.
 */
function ClosedEntry(props: { reason: string; className?: string; children: ReactNode }) {
  const reason = useId();
  const compact = useContext(CompactNavigation);
  return (
    <Tooltip
      side={compact ? "right" : undefined}
      content={
        compact ? (
          <RailHint>
            {props.children} · {props.reason}
          </RailHint>
        ) : (
          props.reason
        )
      }
    >
      <button
        type="button"
        aria-disabled="true"
        aria-describedby={reason}
        className={cn(
          entry,
          "w-full cursor-not-allowed text-left text-muted-foreground",
          props.className,
        )}
      >
        {props.children}
        <Lock aria-hidden className="nav-lock ml-auto" />
        <span id={reason} className="sr-only">
          {props.reason}
        </span>
      </button>
    </Tooltip>
  );
}

/**
 * The sidebar entry of a place whose read `access` answers: its link while you may open it or
 * the console cannot tell, closed with the role it needs, or nothing when no role opens it.
 */
export function GatedEntry(props: {
  access: ReadAccess;
  label: ReactNode;
  className?: string;
  children: ReactElement;
}) {
  switch (props.access.kind) {
    case "never":
      return null;
    case "needs-role":
      return (
        <ClosedEntry reason={roleNeeded(props.access.role)} className={props.className}>
          {props.label}
        </ClosedEntry>
      );
    default:
      return props.children;
  }
}
