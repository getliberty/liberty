import { createContext, useContext } from "react";

/** What the shell offers outside the router: signing out ends the whole workspace. */
export type Chrome = { version?: string | null; signOut: () => void };

export const ChromeContext = createContext<Chrome | undefined>(undefined);

export function useChrome() {
  const chrome = useContext(ChromeContext);
  if (!chrome) throw new Error("ChromeContext is missing: render the workspace inside Console");
  return chrome;
}
