// @vitest-environment happy-dom
import { QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { forkDataset } from "@/features/datasets/commands";
import { DatasetRow } from "@/features/datasets/dataset-row";
import { ForkDatasetDialog } from "@/features/datasets/fork-dialog";
import { checkFork, forkDraft } from "@/features/datasets/form";
import { choose, click, mount, press, settle, typeInto } from "./console-dom";
import { harness, planned, run, success } from "./query-harness";
import { invalidatedReads, planOf, seedReads } from "./write-harness";

const forkPlan = planOf("dataset.fork", "staging", {
  dataset: "staging",
  source: "production",
  aclMode: "private",
});

describe("dataset fork validation", () => {
  it("inherits source visibility by default and rejects invalid or same-name targets", () => {
    const draft = forkDraft("private");
    expect(draft.visibility).toBe("private");
    expect(checkFork("p1", "vault", "private", draft)).toEqual({
      ok: false,
      errors: { target: "Enter a target dataset name." },
    });
    expect(checkFork("p1", "vault", "private", { ...draft, target: "vault" })).toEqual({
      ok: false,
      errors: { target: "Target dataset must differ from the source dataset." },
    });
    expect(checkFork("p1", "vault", "private", { ...draft, target: "Bad Name" })).toEqual({
      ok: false,
      errors: {
        target: "Start with a lowercase letter or digit, then use letters, digits, _ or -.",
      },
    });
    // Inheriting private omits aclMode so the server preserves source ACL mode.
    expect(checkFork("p1", "vault", "private", { ...draft, target: "vault-copy" })).toEqual({
      ok: true,
      input: { project: "p1", source: "vault", target: "vault-copy" },
    });
    // Explicitly overriding visibility sends aclMode.
    expect(
      checkFork("p1", "vault", "private", { ...draft, target: "vault-open", visibility: "public" }),
    ).toEqual({
      ok: true,
      input: { project: "p1", source: "vault", target: "vault-open", aclMode: "public" },
    });
  });

  it("validates time-travel timestamp and revision fields", () => {
    const base = { ...forkDraft("public"), target: "replay" };
    for (const invalidTime of [
      "not-a-date",
      "2026-12-20",
      "December 20, 2026",
      "2026-12-20 00:00:00Z",
    ]) {
      expect(
        checkFork("p1", "production", "public", {
          ...base,
          pointKind: "time",
          atTime: invalidTime,
        }),
      ).toEqual({
        ok: false,
        errors: { atTime: "Enter a valid UTC RFC 3339 timestamp." },
      });
    }
    expect(
      checkFork("p1", "production", "public", {
        ...base,
        pointKind: "time",
        atTime: "2026-12-20T00:00:00Z",
      }),
    ).toEqual({
      ok: true,
      input: {
        project: "p1",
        source: "production",
        target: "replay",
        atTime: "2026-12-20T00:00:00Z",
      },
    });
    expect(
      checkFork("p1", "production", "public", {
        ...base,
        pointKind: "time",
        atTime: "2026-12-20T00:00:00.123456+02:00",
      }),
    ).toEqual({
      ok: true,
      input: {
        project: "p1",
        source: "production",
        target: "replay",
        atTime: "2026-12-20T00:00:00.123456+02:00",
      },
    });
    expect(
      checkFork("p1", "production", "public", {
        ...base,
        pointKind: "revision",
        atRevision: "bad rev",
      }),
    ).toEqual({
      ok: false,
      errors: { atRevision: "Enter a transaction id without spaces." },
    });
    expect(
      checkFork("p1", "production", "public", {
        ...base,
        pointKind: "revision",
        atRevision: "tx-42",
      }),
    ).toEqual({
      ok: true,
      input: { project: "p1", source: "production", target: "replay", atRevision: "tx-42" },
    });
  });
});

describe("dataset fork UI and command", () => {
  it("gates the Fork button on DatasetRow by canFork", () => {
    const { queryClient, api } = harness();
    const dataset = { name: "production", aclMode: "private", description: null };
    const renderRow = (canFork: boolean) =>
      renderToStaticMarkup(
        <QueryClientProvider client={queryClient}>
          <DatasetRow
            api={api}
            queryClient={queryClient}
            project="p1"
            dataset={dataset}
            canFork={canFork}
          />
        </QueryClientProvider>,
      );

    expect(renderRow(true)).toContain("Fork");
    expect(renderRow(false)).not.toContain("Fork");
  });

  it("disables Fork while a mirrored dataset is bootstrapping or failed", () => {
    const { queryClient, api } = harness();
    const mirrorBase = {
      sourceUrl: "https://source.example.test",
      sourceDataset: "production",
      apiVersion: "v2025-02-19",
      hasCursor: false,
      lastTransactionId: null,
      documentsSynced: 0,
      transactionsSynced: 0,
      assetsSynced: 0,
      lastSyncedAt: null,
      lastError: null,
      updatedAt: "2026-12-20T01:00:00Z",
    };
    const renderMirror = (state: "bootstrapping" | "failed" | "streaming" | "paused") =>
      renderToStaticMarkup(
        <QueryClientProvider client={queryClient}>
          <DatasetRow
            api={api}
            queryClient={queryClient}
            project="p1"
            dataset={{
              name: "replica",
              aclMode: "private",
              description: null,
              mirror: { ...mirrorBase, state },
            }}
            canFork
          />
        </QueryClientProvider>,
      );

    for (const blocked of ["bootstrapping", "failed"] as const) {
      const markup = renderMirror(blocked);
      const reason = markup.match(/aria-describedby="([^"]+)"/)?.[1];
      expect(reason).toBeTruthy();
      expect(markup).toContain(`id="${reason}"`);
      expect(markup).toContain(
        blocked === "failed" ? "Recover the mirror" : "initial sync finishes",
      );
      expect(markup).toMatch(/<button[^>]*disabled=""[^>]*>.*Fork<\/button>/);
    }
    for (const allowed of ["streaming", "paused"] as const) {
      expect(renderMirror(allowed)).not.toMatch(/<button[^>]*disabled=""[^>]*>.*Fork<\/button>/);
    }
  });

  it("renders ForkDatasetDialog defaulting visibility to the source dataset ACL mode", async () => {
    const { queryClient, api } = harness();
    await mount(
      <QueryClientProvider client={queryClient}>
        <ForkDatasetDialog
          api={api}
          queryClient={queryClient}
          project="p1"
          source={{ name: "vault", aclMode: "private", description: null }}
          onClose={() => {}}
        />
      </QueryClientProvider>,
    );
    const markup = document.body.innerHTML;
    expect(markup).toContain('aria-label="Fork vault"');
    expect(markup).toContain("Target dataset name");
    expect(markup).toMatch(/aria-pressed="true"[^>]*>Instant<\/button>/);
    expect(markup).toMatch(/aria-pressed="false"[^>]*>Timestamp<\/button>/);
    expect(markup).toMatch(/aria-pressed="false"[^>]*>Revision<\/button>/);
    expect(document.querySelector("select")?.value).toBe("private");
  });

  it("reviews and applies dataset.fork and invalidates datasetList", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request.mockResolvedValueOnce(planned(forkPlan)).mockResolvedValueOnce(
      success({
        name: "staging",
        aclMode: "private",
        source: "production",
        documentsCopied: 12,
        assetsLinked: 2,
      }),
    );
    const options = forkDataset(api, queryClient);
    const input = { project: "p1", source: "production", target: "staging" };
    expect(await run(queryClient, options, { input, dryRun: true })).toEqual({
      kind: "planned",
      plan: forkPlan,
    });
    expect(invalidatedReads(queryClient)).toEqual([]);

    expect(await run(queryClient, options, { input, dryRun: false })).toEqual({
      kind: "forked",
      dataset: {
        name: "staging",
        aclMode: "private",
        source: "production",
        documentsCopied: 12,
        assetsLinked: 2,
      },
    });
    expect(new URL(request.mock.calls[1]?.[0].url ?? "").pathname).toBe(
      "/console/api/v1/commands/dataset.fork",
    );
    expect(await request.mock.calls[1]?.[0].json()).toEqual({ input, dryRun: false });
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "datasetList"]);
  });
});

it("reviews exactly one fork point and warns about making a private source public", async () => {
  const { queryClient, api, request } = harness();
  const input = {
    project: "p1",
    source: "production",
    target: "staging",
    aclMode: "public",
    atRevision: "tx-42",
  };
  const applying = Promise.withResolvers<Response>();
  const onClose = vi.fn();
  request
    .mockResolvedValueOnce(planned(planOf("dataset.fork", "staging", input)))
    .mockReturnValueOnce(applying.promise);
  await mount(
    <QueryClientProvider client={queryClient}>
      <ForkDatasetDialog
        api={api}
        queryClient={queryClient}
        project="p1"
        source={{ name: "production", aclMode: "private", description: null }}
        onClose={onClose}
      />
    </QueryClientProvider>,
  );
  const button = (label: string) =>
    Array.from(document.querySelectorAll("button")).find((el) => el.textContent === label);
  const field = (placeholder: string) => {
    const input = document.querySelector<HTMLInputElement>(`input[placeholder="${placeholder}"]`);
    if (!input) throw new Error(`Missing ${placeholder}`);
    return input;
  };
  await typeInto(field("production-staging"), "staging");
  await choose(document.querySelector("select"), "public");
  expect(document.querySelector('[role="note"]')?.textContent).toContain("Anyone");
  await click(button("Timestamp"));
  await typeInto(field("2026-12-20T00:00:00Z"), "2026-01-01T00:00:00Z");
  await click(button("Revision"));
  await typeInto(field("Transaction ID"), "tx-42");
  await click(button("Review fork"));
  await settle(() => expect(button("Fork dataset")).toBeDefined());
  expect(document.querySelector("input")).toBeNull();
  expect(await request.mock.calls[0]?.[0].json()).toEqual({ input, dryRun: true });
  await click(button("Fork dataset"));
  await settle(() =>
    expect(document.querySelector('[role="status"]')?.textContent).toContain("Forking"),
  );
  await press("Escape");
  expect(onClose).not.toHaveBeenCalled();
  applying.resolve(success({ ...input, name: "staging", documentsCopied: 12, assetsLinked: 2 }));
  await settle(() => expect(button("Done")).toBeDefined());
  expect(await request.mock.calls[1]?.[0].json()).toEqual({ input, dryRun: false });
  expect(document.querySelector('[role="status"]')?.textContent).toContain("Created staging");
  expect(button("Review fork")).toBeUndefined();
  await press("Escape");
  expect(onClose).toHaveBeenCalledOnce();
});
