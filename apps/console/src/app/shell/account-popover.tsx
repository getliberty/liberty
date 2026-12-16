import { LogOut, ShieldCheck } from "lucide-react";
import type { ComponentProps } from "react";
import { Badge } from "@/ui/badge";

import { Popover, PopoverContent, PopoverTrigger } from "@/ui/popover";
import { useChrome } from "./chrome";
import { useStanding } from "./section-access";

function count(size: number, noun: string) {
  return `${size} ${noun}${size === 1 ? "" : "s"}`;
}

/** Who is signed in (`principal.me`), what they hold, and signing out. */
export default function AccountPopover({
  trigger,
  open,
  change,
}: {
  trigger: ComponentProps<"button">;
  open: boolean;
  change: (open: boolean) => void;
}) {
  const { signOut, version } = useChrome();
  const standing = useStanding();
  const principal = standing.data?.result;
  return (
    <Popover open={open} onOpenChange={change}>
      <PopoverTrigger {...trigger} />
      <PopoverContent title="Account" className="w-64">
        <div className="grid gap-1.5 px-2 py-2 text-[0.8125rem]">
          {principal ? (
            <>
              <span className="text-muted-foreground">
                Signed in as {principal.kind === "robot" ? "a robot" : "a person"}
              </span>
              <code className="ident font-medium">{principal.id}</code>
              <span className="text-muted-foreground">
                {count(principal.organizations.length, "organization")},{" "}
                {count(principal.projects.length, "direct project")}
              </span>
              {principal.instanceAdmin && (
                <Badge tone="brand" className="justify-self-start">
                  <ShieldCheck aria-hidden />
                  Instance administrator
                </Badge>
              )}
            </>
          ) : standing.isError ? (
            <span role="alert">Your account details could not load.</span>
          ) : (
            <span role="status">Loading your account…</span>
          )}
        </div>
        <dl className="my-1 grid gap-1 border-y px-2 py-2.5 text-xs text-muted-foreground">
          <Build label="Console" version={import.meta.env.VITE_CONSOLE_VERSION} />
          <Build label="Console server" version={version} />
        </dl>
        <button
          type="button"
          onClick={signOut}
          className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-md px-2 text-sm hover:bg-accent [&_svg]:size-4 [&_svg]:text-muted-foreground"
        >
          <LogOut aria-hidden />
          Sign out
        </button>
      </PopoverContent>
    </Popover>
  );
}

function Build({ label, version }: { label: string; version?: string | null }) {
  return (
    <div className="flex flex-wrap justify-between gap-x-2">
      <dt>{label}</dt>
      <dd className="break-all font-mono">
        {version === "0.0.0" ? "0.0.0 · dev" : version || "Unknown"}
      </dd>
    </div>
  );
}
