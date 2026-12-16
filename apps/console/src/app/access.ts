import { type AuthRequest, authenticate } from "./transport";
import type { openWorkspace } from "./workspace";

type Access =
  | { kind: "pending" }
  | { kind: "load-failed" }
  | { kind: "signed-out"; message?: string; invited?: boolean; signup?: boolean }
  | { kind: "logout-failed" | "check-failed"; message: string }
  | { kind: "ready"; version: string | null; workspace: ReturnType<typeof openWorkspace> };

/** The router and query cache are discarded together before any identity transition. */
export function createAccess(origin: string, changed: () => void) {
  let state: Access = { kind: "pending" };
  let generation = 0;
  let changing: Promise<void> | undefined;
  const listeners = new Set<() => void>();

  function publish(next: Access) {
    if (state.kind === "ready") state.workspace.dispose();
    state = next;
    for (const listener of listeners) listener();
  }

  // A background check must never supersede a cookie-changing response.
  async function refresh() {
    if (changing) {
      await changing;
      if (state.kind !== "ready") return;
    }
    if (state.kind !== "logout-failed") await run({ action: "session" });
  }

  function change(input: AuthRequest) {
    changing ??= run(input).finally(() => {
      changing = undefined;
    });
    return changing;
  }

  async function run(input: AuthRequest) {
    const current = ++generation;
    publish({ kind: "pending" });
    const result = await authenticate(input);
    if (current !== generation) return;
    if (result.kind === "failed") {
      publish({
        kind:
          input.action === "login"
            ? "signed-out"
            : input.action === "logout"
              ? "logout-failed"
              : "check-failed",
        ...(input.action === "login" &&
          input.credentials.invitationCode && {
            invited: true,
            ...(input.credentials.createAccount && { signup: true }),
          }),
        message: result.message,
      });
      return;
    }
    if (input.action !== "session") changed();
    if (result.kind === "anonymous") {
      publish({ kind: "signed-out" });
      return;
    }
    let workspaceModule: typeof import("./workspace");
    try {
      workspaceModule = await import("./workspace");
    } catch {
      if (current === generation) publish({ kind: "load-failed" });
      return;
    }
    if (current !== generation) return;
    const workspace = workspaceModule.openWorkspace(origin, result.stamp, () => {
      if (current === generation)
        publish({
          kind: "check-failed",
          message: "Access changed. Check this session or sign out.",
        });
    });
    publish({ kind: "ready", version: result.version, workspace });
  }

  return {
    snapshot: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    refresh,
    login: (email: string, password: string, invitationCode?: string, createAccount?: boolean) =>
      change({ action: "login", credentials: { email, password, invitationCode, createAccount } }),
    logout: () => change({ action: "logout" }),
  };
}

export type ConsoleAccess = ReturnType<typeof createAccess>;
