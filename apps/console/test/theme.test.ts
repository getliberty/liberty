import { describe, expect, it, vi } from "vitest";
import { createThemeStore, type ThemeEnvironment, themeKey } from "@/app/theme/preference";

function environment(stored: string | null, dark = false) {
  const values = new Map<string, string>(stored === null ? [] : [[themeKey, stored]]);
  let change: (() => void) | undefined;
  const env = {
    storage: {
      getItem: vi.fn((key: string) => values.get(key) ?? null),
      setItem: vi.fn((key: string, value: string) => void values.set(key, value)),
    },
    media: {
      matches: dark,
      addEventListener: vi.fn((_: string, listener: () => void) => {
        change = listener;
      }),
      removeEventListener: vi.fn(),
    },
    root: { dataset: {} as DOMStringMap, style: { colorScheme: "" } },
  };
  const flip = (next: boolean) => {
    env.media.matches = next;
    change?.();
  };
  return { env: env as unknown as ThemeEnvironment & typeof env, values, flip };
}

describe("theme preference", () => {
  it("follows the system until a choice is made, and applies it to the root", () => {
    const { env } = environment(null, true);
    const store = createThemeStore(env);
    expect(store.snapshot()).toEqual({ preference: "system", theme: "dark", persistent: true });
    expect(env.root.dataset.theme).toBe("dark");
    expect(env.root.style.colorScheme).toBe("dark");
  });

  it("persists a choice and restores it in the next page", () => {
    const { env, values } = environment(null);
    createThemeStore(env).choose("dark");
    expect(values.get(themeKey)).toBe("dark");
    const next = createThemeStore(environment(values.get(themeKey) ?? null).env);
    expect(next.snapshot()).toMatchObject({ preference: "dark", theme: "dark" });
  });

  it("treats an unknown stored value as the system theme", () => {
    const store = createThemeStore(environment("sepia").env);
    expect(store.snapshot().preference).toBe("system");
  });

  it("tracks the system only while the preference is system", () => {
    const { env, flip } = environment("system", false);
    const store = createThemeStore(env);
    const listener = vi.fn();
    store.subscribe(listener);
    flip(true);
    expect(store.snapshot().theme).toBe("dark");
    expect(listener).toHaveBeenCalledOnce();
    store.choose("light");
    flip(true);
    expect(store.snapshot().theme).toBe("light");
    store.dispose();
    expect(env.media.removeEventListener).toHaveBeenCalledOnce();
  });

  it("says when the browser refuses storage instead of failing", () => {
    const { env } = environment(null);
    env.storage.getItem.mockImplementation(() => {
      throw new DOMException("blocked", "SecurityError");
    });
    env.storage.setItem.mockImplementation(() => {
      throw new DOMException("blocked", "SecurityError");
    });
    const store = createThemeStore(env);
    expect(store.snapshot()).toMatchObject({ preference: "system", persistent: false });
    store.choose("dark");
    expect(store.snapshot()).toEqual({ preference: "dark", theme: "dark", persistent: false });
    expect(env.root.dataset.theme).toBe("dark");
  });
});
