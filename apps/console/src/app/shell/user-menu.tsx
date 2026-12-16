import { UserRound } from "lucide-react";
import { useState } from "react";
import { buttonClass } from "@/ui/button";
import { useOnDemand } from "@/ui/use-on-demand";
import { useChrome } from "./chrome";
import { useStanding } from "./section-access";

const loadMenu = () => import("./account-popover");

/** Keep the account button usable while its popover loads. */
export function UserMenu() {
  const [open, setOpen] = useState(false);
  const menu = useOnDemand(open, loadMenu);
  const { signOut } = useChrome();
  const principal = useStanding().data?.result;
  const trigger = {
    "aria-label": principal ? `Account ${principal.id}` : "Account",
    title: principal?.id ?? "Account",
    className: buttonClass({ variant: "ghost", size: "icon" }),
    children: (
      <span
        aria-hidden
        className="flex size-7 items-center justify-center rounded-full bg-muted text-xs font-semibold text-foreground ring-1 ring-border"
      >
        {principal ? principal.id.slice(0, 1).toUpperCase() : <UserRound aria-hidden />}
      </span>
    ),
  };
  if (menu.kind === "ready") return <menu.Content trigger={trigger} open={open} change={setOpen} />;
  if (menu.kind === "failed")
    return (
      <button
        type="button"
        className={buttonClass({ variant: "ghost", size: "sm" })}
        onClick={signOut}
      >
        <span className="sr-only">Account menu unavailable. </span>Sign out
      </button>
    );
  return (
    <button
      type="button"
      aria-haspopup="dialog"
      aria-busy={open}
      {...trigger}
      onClick={() => setOpen(!open)}
    />
  );
}
