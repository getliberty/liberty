import { createRootRouteWithContext } from "@tanstack/react-router";
import type { Session } from "@/app/session";
import { AppShell } from "@/app/shell/app-shell";

export const Route = createRootRouteWithContext<Session>()({
  component: AppShell,
});
