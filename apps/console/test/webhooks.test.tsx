import { QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { ConsoleRefused } from "@/app/session";
import { answer } from "@/features/confirm/confirm";
import { createHook, deleteHook, updateHook } from "@/features/webhooks/commands";
import { CreateHookForm } from "@/features/webhooks/create-form";
import {
  blankDraft,
  changedSettings,
  checkDraft,
  createInput,
  draftOf,
  type HookDraft,
  serverFields,
  updateInput,
} from "@/features/webhooks/form";
import { HookDetail } from "@/features/webhooks/hook-detail";
import { lastMessage } from "@/features/webhooks/queries";
import { withRefusal, writeMessage } from "@/features/writes";
import type { HookHook } from "@/generated/types.gen";
import { bare } from "./markup";
import { harness, planned, refused, run, success } from "./query-harness";
import { invalidatedReads, planOf, seedReads } from "./write-harness";

const secret = "whsec-console-signing-secret";
const hook: HookHook = {
  id: "h0123",
  project: "p1",
  name: "Rebuild site",
  description: null,
  dataset: "production",
  url: "https://hooks.example.com/rebuild",
  httpMethod: "POST",
  apiVersion: "v2021-03-25",
  rule: { on: ["create", "delete"], filter: '_type == "post"', projection: null },
  includeDrafts: false,
  includeAllVersions: false,
  headers: [{ name: "Authorization", value: "Bearer t" }],
  hasSecret: true,
  disabled: false,
  createdBy: "u1",
  createdAt: "2026-12-17T10:00:00Z",
  updatedAt: "2026-12-17T10:00:00Z",
};
const plan = planOf("hook.create", "h0123", { id: "h0123", hasSecret: true });
const question = {
  command: "hook.delete",
  subject: "h0123",
  place: "p1",
  identity: "created:1734393600000000",
};
const draft = { ...blankDraft, name: " Rebuild site ", url: " https://hooks.example.com/rebuild " };

describe("webhook form", () => {
  it("sends a new webhook's settings, its secret only when given", () => {
    expect(createInput("p1", draft)).toEqual({
      project: "p1",
      name: "Rebuild site",
      url: "https://hooks.example.com/rebuild",
      dataset: "*",
      http_method: "POST",
      api_version: "v2021-03-25",
      rule: { on: ["create", "update", "delete"], filter: null, projection: null },
      include_drafts: false,
      include_all_versions: false,
      headers: [],
    });
    expect(createInput("p1", { ...draft, secret })).toMatchObject({ secret });
  });

  it.each([
    [{ name: " " }, "name"],
    [{ name: "n".repeat(201) }, "name"],
    [{ url: "hooks.example.com" }, "url"],
    [{ url: "ftp://hooks.example.com" }, "url"],
    [{ url: `https://${"h".repeat(2048)}` }, "url"],
    [{ dataset: "" }, "dataset"],
    [{ dataset: "Prod" }, "dataset"],
    [{ on: [] }, "on"],
    [{ apiVersion: "2021-03-25" }, "apiVersion"],
    [{ apiVersion: "vx" }, "apiVersion"],
    [{ apiVersion: "v2021-6-7" }, "apiVersion"],
    [{ headers: [{ name: "X Token", value: "t" }] }, "headers"],
    [{ headers: [{ name: "X_Token", value: "t" }] }, "headers"],
  ] satisfies [Partial<HookDraft>, string][])(
    "hints %j on %s before any request",
    (change, field) => {
      expect(Object.keys(checkDraft({ ...draft, ...change }))).toEqual([field]);
    },
  );

  it("edits only what changed, keeping the secret and headers unless asked", () => {
    const start = draftOf(hook);
    expect(start.secret).toBe("");
    expect(changedSettings(updateInput(hook, start))).toBe(0);
    expect(updateInput(hook, { ...start, name: "Deploy", filter: "" })).toEqual({
      project: "p1",
      hook: "h0123",
      name: "Deploy",
      rule: { on: ["create", "delete"], filter: null, projection: null },
    });
    expect(updateInput(hook, { ...start, removeSecret: true })).toMatchObject({ secret: null });
    expect(updateInput(hook, { ...start, secret: "new" })).toMatchObject({ secret: "new" });
    expect(updateInput(hook, { ...start, headers: [] })).toMatchObject({ headers: [] });
  });

  it("offers every dataset, the project's datasets, methods and a password field for the secret", () => {
    const { queryClient, api } = harness();
    const markup = renderToStaticMarkup(
      <QueryClientProvider client={queryClient}>
        <CreateHookForm
          api={api}
          queryClient={queryClient}
          project="p1"
          datasets={["production", "staging"]}
          reveal={vi.fn()}
        />
      </QueryClientProvider>,
    );
    expect(markup).toContain('<option value="*" selected="">Every dataset</option>');
    expect(markup).toContain('<option value="staging">staging</option>');
    expect(markup).toContain('<option value="PATCH">PATCH</option>');
    expect(markup).toContain('type="password"');
    expect(markup).toContain(">Review webhook</button>");
    expect(markup).not.toContain("Remove the secret");
  });
});

describe("webhook secrets and refusals", () => {
  it("plans first, then hands the secret only to the view and never to a cache or log", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    const reveal = vi.fn();
    const log = vi.spyOn(console, "log");
    request
      .mockResolvedValueOnce(planned(plan))
      .mockResolvedValueOnce(success({ ...hook, secret }));
    const options = createHook(api, queryClient, reveal);
    const input = createInput("p1", { ...draft, secret });
    expect(await run(queryClient, options, { input, dryRun: true })).toEqual({
      kind: "planned",
      plan,
    });
    expect(reveal).not.toHaveBeenCalled();
    expect(await run(queryClient, options, { input, dryRun: false })).toEqual({
      kind: "created",
      hook,
    });
    expect(reveal).toHaveBeenCalledExactlyOnceWith({ hook, secret });
    const cached = [
      ...queryClient
        .getMutationCache()
        .getAll()
        .map((mutation) => mutation.state.data),
      ...queryClient
        .getQueryCache()
        .getAll()
        .map((query) => query.state.data),
    ];
    expect(JSON.stringify(cached)).not.toContain(secret);
    expect(log).not.toHaveBeenCalled();
    expect(invalidatedReads(queryClient)).toEqual([
      "auditList",
      "hookAttempts",
      "hookList",
      "hookMessages",
    ]);
  });

  it("shows no secret for an unsigned webhook", async () => {
    const { queryClient, api, request } = harness();
    const reveal = vi.fn();
    request.mockResolvedValueOnce(success({ ...hook, hasSecret: false, secret: null }));
    await run(queryClient, createHook(api, queryClient, reveal), {
      input: createInput("p1", draft),
      dryRun: false,
    });
    expect(reveal).not.toHaveBeenCalled();
  });

  it("puts a private target's refusal under the URL field, in the server's words", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(
      refused({ code: "invalid", field: "url", message: "Hostname not allowed" }, 400),
    );
    const failed = await run(queryClient, createHook(api, queryClient, vi.fn()), {
      input: createInput("p1", { ...draft, url: "http://10.0.0.7/in" }),
      dryRun: true,
    }).catch((error: unknown) => error);
    expect(failed).toBeInstanceOf(ConsoleRefused);
    expect((failed as ConsoleRefused).status).toBe(400);
    expect(writeMessage(failed)).toBe("Hostname not allowed");
    expect(withRefusal(failed, serverFields, {}).errors).toEqual({ url: "Hostname not allowed" });
  });

  it("keeps a bodiless 400 generic and a refused rule with the form", async () => {
    const { queryClient, api, request } = harness();
    request.mockResolvedValueOnce(
      new Response(null, { status: 400, headers: { "X-Liberty-Session": "active" } }),
    );
    const failed = await run(queryClient, createHook(api, queryClient, vi.fn()), {
      input: createInput("p1", draft),
      dryRun: true,
    }).catch((error: unknown) => error);
    expect(failed).not.toBeInstanceOf(ConsoleRefused);
    expect(writeMessage(failed)).toBe("The server refused these values. Check them and try again.");
    expect(serverFields.rule).toBeUndefined();
  });

  it("disables at once and rereads the webhooks", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request.mockResolvedValueOnce(success({ ...hook, disabled: true }));
    const input = { project: "p1", hook: "h0123", disabled: true };
    const outcome = await run(queryClient, updateHook(api, queryClient), { input, dryRun: false });
    expect(outcome).toEqual({ kind: "updated", hook: { ...hook, disabled: true } });
    expect(await request.mock.calls[0]?.[0].json()).toEqual({ input, dryRun: false });
    expect(invalidatedReads(queryClient)).toContain("hookList");
  });
});

describe("deleting a webhook", () => {
  const target = { project: "p1", hook: "h0123" };

  it("asks first, then sends the typed id with the question's identity", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request
      .mockResolvedValueOnce(refused({ confirmation: question }))
      .mockResolvedValueOnce(success(null));
    const options = deleteHook(api, queryClient);
    expect(await run(queryClient, options, target)).toEqual({ kind: "confirm", question });
    expect(invalidatedReads(queryClient)).toEqual([]);
    const confirm = answer(question, "h0123");
    expect(await run(queryClient, options, { ...target, confirm })).toEqual({ kind: "done" });
    expect(await request.mock.calls[1]?.[0].json()).toEqual({
      input: target,
      confirm: { subject: "h0123", identity: question.identity },
    });
    expect(invalidatedReads(queryClient)).toContain("hookList");
  });

  it("reports a stale answer and rereads the webhooks", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request.mockResolvedValueOnce(refused({ code: "confirmationStale", message: "changed" }));
    const outcome = await run(queryClient, deleteHook(api, queryClient), {
      ...target,
      confirm: answer(question, "h0123"),
    });
    expect(outcome).toEqual({ kind: "stale" });
    expect(invalidatedReads(queryClient)).toContain("hookList");
  });
});

describe("an open webhook", () => {
  function detail(shown: HookHook, datasets: string[]) {
    const { queryClient, api } = harness();
    queryClient.setQueryData(lastMessage(api, "p1", shown.id).queryKey, {
      result: [
        {
          id: "m1",
          project: "p1",
          dataset: "production",
          createdAt: "2026-12-17T11:00:00Z",
          failureCount: 0,
          payload: "{}",
          resultCode: 200,
          status: "success",
        },
      ],
    });
    return bare(
      renderToStaticMarkup(
        <QueryClientProvider client={queryClient}>
          <HookDetail api={api} queryClient={queryClient} hook={shown} datasets={datasets} />
        </QueryClientProvider>,
      ),
    );
  }

  it("shows a webhook's target, triggers, filter, state and last delivery, never its secret", () => {
    const shown = detail(hook, ["production"]);
    expect(shown).toContain("Rebuild site");
    expect(shown).toContain('<span data-tone="success">Enabled</span>');
    expect(shown).toContain("POST https://hooks.example.com/rebuild");
    expect(shown).toContain('<span data-tone="neutral">Create</span>');
    expect(shown).not.toContain(">Update<");
    expect(shown).toContain("<code>_type == &quot;post&quot;</code>");
    expect(shown).toContain('<span data-tone="success">Delivered</span>');
    expect(shown).toContain(">Disable</button>");
    expect(shown).toContain('<section aria-label="Delivery log of Rebuild site">');
    expect(shown).not.toContain("whsec");
    const disabled = detail({ ...hook, id: "h9", disabled: true, dataset: "*" }, []);
    expect(disabled).toContain('<span data-tone="neutral">Disabled</span>');
    expect(disabled).toContain(">Enable</button>");
    expect(disabled).toContain("Every dataset");
  });
});
