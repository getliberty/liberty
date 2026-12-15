import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createAccess } from "./app/access";
import { Console } from "./app/console";
import { ThemeContext } from "./app/theme/context";
import { createThemeStore } from "./app/theme/preference";
import "./app/theme.css";

const element = document.getElementById("root");
if (!element) throw new Error("Missing console root");

const theme = createThemeStore({
  // Read lazily: a browser that blocks storage throws on access, which the store reports.
  storage: {
    getItem: (key) => localStorage.getItem(key),
    setItem: (key, value) => localStorage.setItem(key, value),
  },
  media: matchMedia("(prefers-color-scheme: dark)"),
  root: document.documentElement,
});
const changes = new BroadcastChannel("liberty-console");
const access = createAccess(location.origin, () => changes.postMessage("refresh"));
changes.onmessage = access.refresh;
window.addEventListener("pageshow", (event) => {
  if (event.persisted) return access.refresh();
});
createRoot(element).render(
  <StrictMode>
    <ThemeContext value={theme}>
      <Console access={access} />
    </ThemeContext>
  </StrictMode>,
);
await access.refresh();
