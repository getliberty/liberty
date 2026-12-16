import { QueryErrorResetBoundary } from "@tanstack/react-query";
import { createRouter, type RouterHistory, useRouter } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { LoadError, Pending, Unavailable } from "@/routes/-feedback";
import { routeTree } from "@/routeTree.gen";
import type { Session } from "./session";
import { OrganizationNames } from "./shell/organization-names";

export function consoleRouter(context: Session, history?: RouterHistory) {
  return createRouter({
    routeTree,
    history,
    context,
    Wrap: QueryErrorResetBoundary,
    InnerWrap: WorkspaceNames,
    basepath: import.meta.env.BASE_URL,
    defaultPreload: "intent",
    defaultPreloadStaleTime: 0,
    defaultErrorComponent: LoadError,
    defaultNotFoundComponent: Unavailable,
    defaultPendingComponent: Pending,
  });
}

declare module "@tanstack/react-router" {
  interface Register {
    router: ReturnType<typeof consoleRouter>;
  }
}

// Load names alongside the first route, only once the signed-in workspace mounts.
function WorkspaceNames({ children }: { children: ReactNode }) {
  const { api } = useRouter().options.context;
  return <OrganizationNames api={api}>{children}</OrganizationNames>;
}
