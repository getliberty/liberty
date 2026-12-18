import { createBrowserHistory } from "@tanstack/react-router";
import { expect, it, vi } from "vitest";
import * as routing from "@/app/router";
import { openWorkspace } from "@/app/workspace";

it("releases the browser history wrappers and listeners after each session", () => {
  const pushState = vi.fn();
  const replaceState = vi.fn();
  const browser = {
    history: { pushState, replaceState, state: { key: "start", __TSR_index: 0 } },
    location: new URL("https://admin.example.test/console/"),
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  };
  const create = routing.consoleRouter;
  const router = vi
    .spyOn(routing, "consoleRouter")
    .mockImplementation((context) => create(context, createBrowserHistory({ window: browser })));
  try {
    for (const stamp of ["first", "second"]) {
      const workspace = openWorkspace(browser.location.origin, stamp, vi.fn());
      expect(browser.history.pushState).not.toBe(pushState);
      workspace.dispose();
      expect(browser.history.pushState).toBe(pushState);
      expect(browser.history.replaceState).toBe(replaceState);
      for (const [event, listener] of browser.addEventListener.mock.calls) {
        expect(browser.removeEventListener.mock.calls).toContainEqual(
          expect.arrayContaining([event, listener]),
        );
      }
    }
  } finally {
    router.mockRestore();
  }
});
