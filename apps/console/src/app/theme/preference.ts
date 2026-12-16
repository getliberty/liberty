/** What the person chose; `system` follows the operating system's light or dark setting. */
export type ThemePreference = "system" | "light" | "dark";
export type Theme = "light" | "dark";

export const themePreferences: readonly ThemePreference[] = ["system", "light", "dark"];
export const themeKey = "liberty-console-theme";

/** The browser surfaces the store touches, injected so tests run without a DOM. */
export type ThemeEnvironment = {
  storage: Pick<Storage, "getItem" | "setItem">;
  /** `(prefers-color-scheme: dark)` */
  media: Pick<MediaQueryList, "matches" | "addEventListener" | "removeEventListener">;
  root: { dataset: DOMStringMap; style: { colorScheme: string } };
};

export type ThemeSnapshot = {
  preference: ThemePreference;
  theme: Theme;
  /** False when the browser refuses storage: the choice then lasts only for this page. */
  persistent: boolean;
};

function parse(stored: string | null): ThemePreference {
  return themePreferences.find((option) => option === stored) ?? "system";
}

/** Reads the stored choice; a browser that blocks storage keeps the system theme. */
function load(storage: ThemeEnvironment["storage"]) {
  try {
    return { preference: parse(storage.getItem(themeKey)), persistent: true };
  } catch {
    // Storage refused (a privacy setting): a typed outcome, shown in the theme menu.
    return { preference: "system" as const, persistent: false };
  }
}

/** The theme preference, persisted locally and applied to `<html data-theme>`. */
export function createThemeStore(environment: ThemeEnvironment) {
  const { storage, media, root } = environment;
  const listeners = new Set<() => void>();
  const loaded = load(storage);
  let snapshot: ThemeSnapshot = { ...loaded, theme: resolve(loaded.preference) };

  function resolve(preference: ThemePreference): Theme {
    if (preference !== "system") return preference;
    return media.matches ? "dark" : "light";
  }

  function publish(next: Omit<ThemeSnapshot, "theme">) {
    snapshot = { ...next, theme: resolve(next.preference) };
    root.dataset.theme = snapshot.theme;
    root.style.colorScheme = snapshot.theme;
    for (const listener of listeners) listener();
  }

  function choose(preference: ThemePreference) {
    let persistent = true;
    try {
      storage.setItem(themeKey, preference);
    } catch {
      // Storage refused: the choice still applies, and the snapshot says it will not last.
      persistent = false;
    }
    publish({ preference, persistent });
  }

  const followSystem = () => publish(snapshot);
  media.addEventListener("change", followSystem);
  publish(snapshot);

  return {
    snapshot: () => snapshot,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    choose,
    dispose: () => media.removeEventListener("change", followSystem),
  };
}

export type ThemeStore = ReturnType<typeof createThemeStore>;
