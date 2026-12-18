// @vitest-environment happy-dom
import { QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { expect, it, vi } from "vitest";
import { CreateHookForm } from "@/features/webhooks/create-form";
import { EditHookForm } from "@/features/webhooks/edit-form";
import type { HookHook } from "@/generated/types.gen";
import { click, mount, settle, typeInto } from "./console-dom";
import { harness, planned, success } from "./query-harness";
import { planOf } from "./write-harness";

const secret = "whsec-typed-into-the-form";
const hook: HookHook = {
  id: "h0123",
  project: "p1",
  name: "Rebuild site",
  description: null,
  dataset: "production",
  url: "https://hooks.example.com/rebuild",
  httpMethod: "POST",
  apiVersion: "v2021-03-25",
  rule: { on: ["create"], filter: null, projection: null },
  includeDrafts: false,
  includeAllVersions: false,
  headers: [],
  hasSecret: false,
  disabled: false,
  createdBy: "u1",
  createdAt: "2026-12-17T10:00:00Z",
  updatedAt: "2026-12-17T10:00:00Z",
};

/** Types `text` into the field labelled `label`, as a person would. */
async function fill(label: string, text: string) {
  const labelled = [...document.querySelectorAll("label")].find((l) => l.textContent === label);
  const input = labelled && document.getElementById(labelled.htmlFor);
  if (!(input instanceof HTMLInputElement)) throw new Error(`No field labelled ${label}`);
  await typeInto(input, text);
}

/** Lets timers due now run (a finished mutation is collected on one). */
const collected = () => act(() => new Promise((done) => setTimeout(done, 10)));

const submit = () => click(document.querySelector('button[type="submit"]'));

/** Every mutation the session's cache still holds, state and variables, as text. */
function cached(queryClient: ReturnType<typeof harness>["queryClient"]) {
  return JSON.stringify(
    queryClient
      .getMutationCache()
      .getAll()
      .map((mutation) => mutation.state),
  );
}

it("forgets a created webhook's typed secret once the webhook is created", async () => {
  const { queryClient, api, request } = harness();
  request
    .mockResolvedValueOnce(planned(planOf("hook.create", "h0123", { id: "h0123" })))
    .mockResolvedValueOnce(success({ ...hook, hasSecret: true, secret }));
  const reveal = vi.fn();
  await mount(
    <QueryClientProvider client={queryClient}>
      <CreateHookForm
        api={api}
        queryClient={queryClient}
        project="p1"
        datasets={["production"]}
        reveal={reveal}
      />
    </QueryClientProvider>,
  );
  await fill("Name", "Rebuild site");
  await fill("URL", "https://hooks.example.com/rebuild");
  await fill("Secret (optional)", secret);
  await submit();
  await settle(() => expect(document.body.textContent).toContain("Create webhook"));
  await submit();
  await settle(() => expect(document.body.textContent).toContain("Created Rebuild site."));
  expect(reveal).toHaveBeenCalledOnce();
  await collected();
  expect(cached(queryClient)).not.toContain(secret);
});

async function mountEditor() {
  const { queryClient, api, request } = harness();
  await mount(
    <QueryClientProvider client={queryClient}>
      <EditHookForm
        api={api}
        queryClient={queryClient}
        hook={hook}
        datasets={["production"]}
        onClose={vi.fn()}
      />
    </QueryClientProvider>,
  );
  return { queryClient, request };
}

it("links each webhook group to its own validation message", async () => {
  const { request } = await mountEditor();
  await click(document.querySelector("fieldset input[type=checkbox]:checked"));
  await click([...document.querySelectorAll("button")].find((b) => b.textContent === "Add header"));
  await submit();
  const invalid = document.querySelectorAll("fieldset[aria-describedby]");
  expect(invalid).toHaveLength(2);
  for (const field of invalid) {
    expect(field.querySelector("[role=alert]")?.id).toBe(field.getAttribute("aria-describedby"));
  }
  expect(request).not.toHaveBeenCalled();
});

it("forgets an edited webhook's new secret once the change is applied", async () => {
  const { queryClient, request } = await mountEditor();
  request
    .mockResolvedValueOnce(planned(planOf("hook.update", "h0123", { id: "h0123" })))
    .mockResolvedValueOnce(success({ ...hook, hasSecret: true }));
  await fill("Secret (optional)", secret);
  await submit();
  await settle(() => expect(document.body.textContent).toContain("Apply change"));
  await submit();
  await settle(() => expect(document.body.textContent).toContain("Saved."));
  await collected();
  expect(cached(queryClient)).not.toContain(secret);
  const typed = document.querySelector<HTMLInputElement>('input[type="password"]');
  expect(typed?.value).toBe("");
});
