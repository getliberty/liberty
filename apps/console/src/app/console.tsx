import { type ReactNode, useState, useSyncExternalStore } from "react";
import { ThemeSwitch } from "@/app/theme/theme-switch";
import { Button } from "@/ui/button";
import { Field } from "@/ui/field";
import { Input } from "@/ui/input";
import type { ConsoleAccess } from "./access";
import Invitation from "./invitation";
import { Password } from "./password";
import { Wordmark } from "./shell/brand";
import { ChromeContext } from "./shell/chrome";

function SessionError({ message }: { message: string }) {
  return (
    <p
      role="alert"
      className="rounded-lg bg-destructive-subtle px-3 py-2.5 text-sm wrap-anywhere text-destructive"
    >
      {message}
    </p>
  );
}

function SignIn({
  access,
  message,
  busy,
}: {
  access: ConsoleAccess;
  message?: string;
  busy?: boolean;
}) {
  const invite = new URLSearchParams(location.search).get("invite");
  const [inviting, toggle] = useState(invite === "1" || invite === "admin");

  return (
    <form
      method="post"
      className="grid gap-5"
      aria-busy={busy}
      onSubmit={async (event) => {
        event.preventDefault();
        const form = event.currentTarget;
        const data = new FormData(form);
        await access.login(
          String(data.get("email")),
          String(data.get("password")),
          data.get("invitationCode")?.toString().trim(),
          data.has("createAccount") || undefined,
        );
        // Refused secrets leave the page; everything else stays to be corrected.
        for (const secret of form.querySelectorAll<HTMLInputElement>("input[type=password]"))
          secret.value = "";
      }}
    >
      <div className="grid gap-1">
        <h1 className="text-2xl font-semibold tracking-[-0.035em]">
          {inviting ? "Accept invitation" : "Sign in"}
        </h1>
        <p className="text-[0.8125rem] text-muted-foreground">
          {inviting
            ? invite === "admin"
              ? "Accepting gives you instance administrator access."
              : "Use the invited email address."
            : "Use your Liberty account."}
        </p>
      </div>
      {message && <SessionError message={message} />}
      <Field label="Email">
        {(control) => (
          <Input {...control} type="email" name="email" autoComplete="username" required />
        )}
      </Field>
      {inviting ? <Invitation project={invite === "1"} /> : <Password />}
      <button
        type="button"
        className="cursor-pointer justify-self-start text-[0.8125rem] font-medium text-brand hover:underline"
        aria-expanded={inviting}
        onClick={() => toggle(!inviting)}
      >
        {inviting ? "Sign in without a code" : "Have an invitation code?"}
      </button>
      <Button type="submit" className="mt-1 min-h-10" disabled={busy}>
        {busy ? "Checking access…" : inviting ? "Accept invitation" : "Sign in"}
      </Button>
    </form>
  );
}

/** A state between sessions: what happened and the one action that moves on. */
function Interlude(props: { message: string; children: ReactNode }) {
  return (
    <div className="grid gap-4">
      <SessionError message={props.message} />
      <div className="flex flex-wrap gap-2">{props.children}</div>
    </div>
  );
}

/** A single, quiet surface for all session states. */
function Gate(props: { children: ReactNode; signOut?: () => void }) {
  return (
    <div className="relative grid min-h-dvh place-items-center bg-background px-5 py-20 sm:bg-linear-to-b sm:from-brand-subtle sm:to-sidebar">
      <div className="absolute top-5 right-5 flex gap-1">
        <ThemeSwitch />
        {props.signOut && (
          <Button variant="ghost" onClick={props.signOut}>
            Sign out
          </Button>
        )}
      </div>
      <main className="w-full max-w-[27rem] sm:rounded-2xl sm:border sm:bg-card sm:p-9 sm:shadow-popover">
        <div className="mb-8">
          <Wordmark product="Console" size="lg" />
        </div>
        {props.children}
      </main>
    </div>
  );
}

export function Console({ access }: { access: ConsoleAccess }) {
  const state = useSyncExternalStore(access.subscribe, access.snapshot);
  if (state.kind === "ready") {
    return (
      <ChromeContext value={{ signOut: access.logout, version: state.version }}>
        {state.workspace.view}
      </ChromeContext>
    );
  }
  const canSignOut = state.kind === "load-failed" || state.kind === "check-failed";
  return (
    <Gate signOut={canSignOut ? access.logout : undefined}>
      {state.kind === "pending" && (
        <p role="status" className="text-muted-foreground">
          Checking access…
        </p>
      )}
      {state.kind === "signed-out" && <SignIn access={access} {...state} />}
      {state.kind === "check-failed" && (
        <Interlude message={state.message}>
          <Button onClick={access.refresh}>Check session again</Button>
        </Interlude>
      )}
      {state.kind === "logout-failed" && (
        <Interlude message={state.message}>
          <Button onClick={access.logout}>Retry sign out</Button>
        </Interlude>
      )}
      {state.kind === "load-failed" && (
        <Interlude message="Couldn’t load the console. Reload to get the latest version.">
          <Button onClick={() => location.reload()}>Reload</Button>
        </Interlude>
      )}
    </Gate>
  );
}
