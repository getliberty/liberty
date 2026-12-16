import { createContext, useContext, useSyncExternalStore } from "react";
import type { ThemeStore } from "./preference";

export const ThemeContext = createContext<ThemeStore | undefined>(undefined);

/** The theme store `main.tsx` provides; the menu reads and changes it. */
export function useTheme() {
  const store = useContext(ThemeContext);
  if (!store) throw new Error("ThemeContext is missing: render inside <ThemeContext>");
  const snapshot = useSyncExternalStore(store.subscribe, store.snapshot, store.snapshot);
  return { ...snapshot, choose: store.choose };
}
