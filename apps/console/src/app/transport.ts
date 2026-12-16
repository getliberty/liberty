export const sessionHeader = "X-Liberty-Session";
export const rateLimited = "Too many attempts. Wait before trying again.";
export const transport = {
  mode: "same-origin",
  cache: "no-store",
  credentials: "same-origin",
  redirect: "error",
  headers: { "X-Liberty-Console": "1" },
} satisfies RequestInit;

export type AuthRequest =
  | { action: "session" | "logout" }
  | {
      action: "login";
      credentials: {
        email: string;
        password: string;
        invitationCode?: string;
        createAccount?: boolean;
      };
    };
export type AuthResult =
  | { kind: "authenticated"; stamp: string; version: string | null }
  | { kind: "anonymous" }
  | { kind: "failed"; message: string };

export async function authenticate(input: AuthRequest): Promise<AuthResult> {
  const failed: AuthResult = {
    kind: "failed",
    message:
      input.action === "logout"
        ? "Sign-out could not be confirmed. Retry before leaving this device."
        : "The console is unavailable. Try again.",
  };
  let response: Response;
  try {
    response = await fetch(`/console/api/v1/auth/${input.action}`, {
      ...transport,
      method: input.action === "session" ? "GET" : "POST",
      ...(input.action === "login" && {
        headers: { ...transport.headers, "Content-Type": "application/json" },
        body: JSON.stringify(input.credentials),
      }),
    });
  } catch {
    return failed;
  }
  if (response.status === 204) {
    if (input.action === "logout") return { kind: "anonymous" };
    const stamp = response.headers.get(sessionHeader);
    return stamp
      ? { kind: "authenticated", stamp, version: response.headers.get("X-Liberty-Version") }
      : failed;
  }
  if (input.action === "logout") return failed;
  if (response.status === 401 && input.action === "session") return { kind: "anonymous" };
  if (response.status === 400 && input.action === "login" && input.credentials.invitationCode) {
    if (
      input.credentials.createAccount &&
      response.headers.get("content-type")?.includes("application/json")
    ) {
      try {
        const advice = await response.json();
        if (advice?.error === "password_too_short" && Number.isSafeInteger(advice.minimum))
          return {
            kind: "failed",
            message: `Choose a password with at least ${advice.minimum} characters.`,
          };
      } catch {
        return failed;
      }
    }
    return {
      kind: "failed",
      message:
        "Invitation not accepted. Use the invited email and the latest code, or ask for a new invitation.",
    };
  }
  if (response.status === 401 || response.status === 403) {
    return {
      kind: "failed",
      message:
        "Check your email and password. You need project or organization membership, or instance administrator access.",
    };
  }
  if (response.status === 429) return { kind: "failed", message: rateLimited };
  return failed;
}
