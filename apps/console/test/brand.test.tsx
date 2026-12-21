// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";

import { afterEach, expect, it, vi } from "vitest";
import { createAccess } from "@/app/access";
import { Console } from "@/app/console";

import { ThemeContext } from "@/app/theme/context";
import { createThemeStore } from "@/app/theme/preference";

import { click, mount, settle, typeInto } from "./console-dom";

function makeTheme() {
  return createThemeStore({
    storage: { getItem: () => null, setItem: vi.fn() },
    media: { matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() },
    root: { dataset: {}, style: { colorScheme: "" } },
  });
}

it("shows the brand on the page before sign-in", () => {
  const theme = makeTheme();
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  const element = document.createElement("div");
  const root = createRoot(element);
  act(() =>
    root.render(
      <ThemeContext value={theme}>
        <Console access={createAccess("https://admin.example.test", vi.fn())} />
      </ThemeContext>,
    ),
  );
  expect(element.querySelector("main")?.textContent).toContain("LibertyConsole");
  expect(element.textContent).toContain("Checking access…");
  const logo = element.querySelector("main img");
  expect(logo?.getAttribute("src")).toContain("peak-symbol.svg");
  expect(logo?.getAttribute("aria-hidden")).toBe("true");
  act(() => theme.choose("dark"));
  expect(logo?.getAttribute("src")).toContain("peak-symbol.svg");
  expect(logo?.classList.contains("dark:invert")).toBe(true);
  expect(element.querySelector("main")?.textContent).not.toMatch(/sanity/i);
  act(() => root.unmount());
});

afterEach(() => {
  vi.unstubAllGlobals();
  history.replaceState(null, "", "/");
});

it.each(["/console/", "/console/?invite=1", "/console/?invite=admin"])(
  "accepts a pasted code only through the login body from %s",
  async (path) => {
    const signup = path.endsWith("=admin");
    history.replaceState(null, "", path);
    const request = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(new Response(null, { status: 401 }))
      .mockResolvedValueOnce(
        signup
          ? Response.json({ error: "password_too_short", minimum: 17 }, { status: 400 })
          : new Response("private-invite", { status: 400 }),
      );
    vi.stubGlobal("fetch", request);
    const access = createAccess(location.origin, vi.fn());
    await access.refresh();
    await mount(
      <ThemeContext value={makeTheme()}>
        <Console access={access} />
      </ThemeContext>,
    );
    const code = () => document.querySelector<HTMLInputElement>('input[name="invitationCode"]');
    if (path === "/console/") {
      expect(code()).toBeNull();
      await click(document.querySelector("form button[aria-expanded=false]"));
    }
    await settle(() => expect(code()).toBeTruthy());
    const field = code();
    if (!field) throw new Error("Missing code field");
    expect(field.type).toBe("password");
    await typeInto(field, "  private-invite  ");
    const choice = document.querySelector('input[name="createAccount"]');
    if (signup) await click(choice);
    if (path.endsWith("=1")) expect(choice).toBeNull();
    const email = document.querySelector<HTMLInputElement>('input[name="email"]');
    const password = document.querySelector<HTMLInputElement>('input[name="password"]');
    if (!email || !password) throw new Error("Missing credentials");
    await typeInto(email, "person@example.test");
    expect(password.autocomplete).toBe(signup ? "new-password" : "current-password");
    await typeInto(password, "secret");
    await click(document.querySelector("form button[type=submit]"));
    expect(request).toHaveBeenLastCalledWith(
      "/console/api/v1/auth/login",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          email: "person@example.test",
          password: "secret",
          invitationCode: "private-invite",
          ...(signup && { createAccount: true }),
        }),
      }),
    );
    expect(document.querySelector('[role="alert"]')?.textContent).toContain(
      signup ? "17 characters" : "Invitation not accepted",
    );
    expect(JSON.stringify(access.snapshot())).not.toContain("private-invite");
    expect(document.body.innerHTML).not.toContain("private-invite");
    expect(location.href).not.toContain("private-invite");
    await settle(() => expect(code()?.value).toBe(""));
    // What was refused is corrected, not retyped: only the secrets are gone.
    expect(email.isConnected).toBe(true);
    expect(email.value).toBe("person@example.test");
    expect(password.isConnected && password.value).toBe("");
    await click(document.querySelector("form button[aria-expanded=true]"));
    expect(code()).toBeNull();
  },
);
