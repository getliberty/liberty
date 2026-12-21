import { Outlet } from "@tanstack/react-router";
import { Menu, Monitor, Moon, PanelLeft, Sun } from "lucide-react";
import { useId, useState } from "react";
import { CommandPalette } from "@/app/palette/command-palette";
import { ThemeSwitch } from "@/app/theme/theme-switch";
import { IconButton } from "@/ui/button";
import { Sheet } from "@/ui/sheet";
import { TooltipProvider } from "@/ui/tooltip";
import { Breadcrumb } from "./breadcrumb";
import { CompactNavigation } from "./nav-link";
import { RefreshNotice } from "./refresh-notice";
import { useSectionFilter } from "./section-access";
import { Sidebar } from "./sidebar";
import { UserMenu } from "./user-menu";

/** The signed-in frame: the sidebar (a sheet on narrow screens), the top bar and the view. */
export function AppShell() {
  const sidebar = useId();
  const [expanded, setExpanded] = useState(true);
  const [navigating, setNavigating] = useState(false);
  return (
    <TooltipProvider>
      <div className="min-h-dvh lg:flex lg:bg-sidebar lg:p-2">
        <aside
          id={sidebar}
          data-compact={!expanded}
          className="sticky top-2 -ml-2 h-[calc(100dvh-1rem)] w-60 shrink-0 transition-[width] duration-180 ease-out data-[compact=true]:w-14 max-lg:hidden"
        >
          <CompactNavigation value={!expanded}>
            <Sidebar />
          </CompactNavigation>
        </aside>
        <Sheet open={navigating} onOpenChange={setNavigating} title="Navigation">
          <Sidebar onNavigate={() => setNavigating(false)} />
        </Sheet>
        <div className="flex min-h-dvh min-w-0 flex-1 flex-col bg-background lg:min-h-0 lg:rounded-[0.875rem] lg:border lg:border-border lg:shadow-raised">
          <header className="sticky top-0 z-30 flex h-14 shrink-0 items-center gap-2 border-b border-border bg-background px-3 sm:gap-3 sm:px-5 lg:rounded-t-xl">
            <IconButton
              aria-label="Open navigation"
              aria-haspopup="dialog"
              aria-expanded={navigating}
              className="lg:hidden"
              onClick={() => setNavigating(true)}
            >
              <Menu aria-hidden />
            </IconButton>
            <IconButton
              aria-label="Toggle sidebar"
              aria-controls={sidebar}
              aria-expanded={expanded}
              title={expanded ? "Collapse sidebar" : "Expand sidebar"}
              className="-ml-2 text-muted-foreground max-lg:hidden"
              onClick={() => setExpanded((open) => !open)}
            >
              <PanelLeft aria-hidden />
            </IconButton>
            <div className="min-w-0 flex-1">
              <Breadcrumb />
            </div>
            <WorkspaceActions />
          </header>
          <main className="mx-auto w-full max-w-7xl px-4 py-5 sm:px-7 sm:py-7 xl:px-10 2xl:px-12">
            <RefreshNotice />
            <Outlet />
          </main>
        </div>
      </div>
    </TooltipProvider>
  );
}

function WorkspaceActions() {
  const include = useSectionFilter();
  return (
    <>
      <CommandPalette include={include} />
      <ThemeSwitch icons={{ system: Monitor, light: Sun, dark: Moon }} />
      <UserMenu />
    </>
  );
}
