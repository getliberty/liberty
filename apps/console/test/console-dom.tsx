import { QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, RouterProvider } from "@tanstack/react-router";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, vi } from "vitest";
import { consoleRouter } from "@/app/router";
import { ChromeContext } from "@/app/shell/chrome";
import { ThemeContext } from "@/app/theme/context";
import { createThemeStore } from "@/app/theme/preference";
import { harness } from "./query-harness";

/**
 * Rendering into a happy-dom document for keyboard and focus tests: a test file opts in with
 * `// @vitest-environment happy-dom` and imports what it needs from here.
 */
beforeAll(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
});

let root: Root | undefined;
afterEach(async () => {
  await act(async () => root?.unmount());
  root = undefined;
  document.body.innerHTML = "";
  setViewportWidth(defaultWidth);
});

// happy-dom's window width, which media queries such as `(min-width: 64rem)` read.
const defaultWidth = 1024;

/** Resizes the window, as a phone or a narrow browser would be; each test starts at 1024 px. */
export function setViewportWidth(width: number) {
  const { happyDOM } = window as unknown as {
    happyDOM: { setViewport(viewport: { width: number }): void };
  };
  happyDOM.setViewport({ width });
}

/** Renders a tree into the document; the next test starts from an empty body. */
export async function mount(tree: ReactNode) {
  const element = document.createElement("div");
  document.body.append(element);
  root = createRoot(element);
  await act(async () => root?.render(tree));
}

/** The signed-in console at `path`, every command answered by `answer`. */
export async function openConsole(path: string, answer: (request: Request) => Promise<Response>) {
  const context = harness();
  context.request.mockImplementation(answer);
  const history = createMemoryHistory({ initialEntries: [`${import.meta.env.BASE_URL}${path}`] });
  const router = consoleRouter(context, history);
  const signOut = vi.fn();
  const theme = createThemeStore({
    storage: { getItem: () => null, setItem: vi.fn() },
    media: { matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() },
    root: { dataset: {}, style: { colorScheme: "" } },
  });
  await router.load();
  await mount(
    <ChromeContext value={{ signOut }}>
      <ThemeContext value={theme}>
        <QueryClientProvider client={context.queryClient}>
          <RouterProvider router={router} />
        </QueryClientProvider>
      </ThemeContext>
    </ChromeContext>,
  );
  return { router, signOut, theme, request: context.request };
}

/** A key pressed on whatever has focus, as a person would. */
export async function press(key: string, modifiers: KeyboardEventInit = {}) {
  const target = document.activeElement ?? document.body;
  await act(async () => {
    target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, ...modifiers }));
  });
}

/** A click on an element, with React's updates applied. */
export async function click(element: Element | null | undefined) {
  if (!(element instanceof HTMLElement)) throw new Error("Nothing to click");
  await act(async () => element.click());
}

/** Picks an option of a native select, the way a person's choice reaches React. */
export async function choose(select: HTMLSelectElement | null | undefined, value: string) {
  if (!select) throw new Error("No select to choose in");
  await act(async () => {
    // React tracks the value it last set: go through the native setter so it sees the change.
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set?.call(select, value);
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

/** Lets React apply what arrived meanwhile until `check` passes. */
export async function settle(check: () => unknown) {
  await vi.waitFor(
    async () => {
      await act(async () => {});
      await check();
    },
    { timeout: 5000 },
  );
}

export async function typeInto(input: HTMLInputElement | HTMLTextAreaElement, text: string) {
  await act(async () => {
    input.focus();
    // React tracks the value it last set: go through the native setter so it sees the change.
    const proto =
      input instanceof HTMLTextAreaElement
        ? HTMLTextAreaElement.prototype
        : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
