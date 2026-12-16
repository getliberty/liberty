import { QueryClientProvider } from "@tanstack/react-query";
import { RouterProvider } from "@tanstack/react-router";
import { consoleRouter } from "./router";
import { createSession } from "./session";

export function openWorkspace(origin: string, stamp: string, onAccessLost: () => void) {
  const session = createSession(origin, stamp, fetch, onAccessLost);
  const router = consoleRouter(session);
  return {
    dispose() {
      session.dispose();
      router.history?.destroy();
    },
    view: (
      <QueryClientProvider client={session.queryClient}>
        <RouterProvider router={router} />
      </QueryClientProvider>
    ),
  };
}
