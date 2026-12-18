import { QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { answer } from "@/features/confirm/confirm";
import { promoteMirror } from "@/features/datasets/commands";
import { DatasetRow } from "@/features/datasets/dataset-row";
import { MirrorBadge, MirrorPanel } from "@/features/datasets/mirror-panel";
import type { DatasetMirrorInfo, DatasetMirrorStateKind } from "@/generated/types.gen";
import { harness, refused, run, success } from "./query-harness";
import { invalidatedReads, seedReads } from "./write-harness";

const baseMirror: DatasetMirrorInfo = {
  sourceUrl: "https://source.example.test",
  sourceDataset: "production",
  apiVersion: "v2025-02-19",
  state: "streaming",
  hasCursor: true,
  lastTransactionId: "txn-42",
  documentsSynced: 1250,
  transactionsSynced: 42,
  assetsSynced: 18,
  lastSyncedAt: "2026-12-20T01:00:00Z",
  lastError: null,
  updatedAt: "2026-12-20T01:00:00Z",
};

const promoteQuestion = {
  command: "dataset.mirror.promote",
  subject: "replica",
  place: "p1/replica",
  identity: "created:1734393600000000",
};

describe("mirror status UI", () => {
  it.each<[DatasetMirrorStateKind, string]>([
    ["bootstrapping", "brand"],
    ["streaming", "success"],
    ["paused", "warning"],
    ["failed", "destructive"],
  ])("renders state %s with tone %s", (state, tone) => {
    const markup = renderToStaticMarkup(<MirrorBadge state={state} />);
    expect(markup).toContain(`data-tone="${tone}"`);
    expect(markup).toContain(state);
  });

  it.each(["failed", "paused", "streaming", "bootstrapping"] as const)(
    "separates sync age from %s state",
    (state) => {
      const panel = (lastSyncedAt: string | null, now: string) =>
        renderToStaticMarkup(
          <MirrorPanel mirror={{ ...baseMirror, state, lastSyncedAt }} now={Date.parse(now)} />,
        );
      expect(panel(baseMirror.lastSyncedAt, "2026-12-20T01:00:02Z")).toContain(
        "Last sync · 2s ago",
      );
      expect(panel(baseMirror.lastSyncedAt, "2026-12-20T01:05:00Z")).toContain(
        "Last sync · 5m ago",
      );
      expect(panel(null, "2026-12-20T01:05:00Z")).toContain("No sync yet");
    },
  );

  it("renders read-only replica badge, sync age, cursor status, sanitized source, synced counts, and safe errors", () => {
    const now = Date.parse("2026-12-20T01:05:00Z");
    const streaming = renderToStaticMarkup(<MirrorPanel mirror={baseMirror} now={now} />);
    expect(streaming).toContain("Read-only replica");
    expect(streaming).toContain("Last sync · 5m ago");
    expect(streaming).toContain("Streaming changes from the source");
    expect(streaming).toContain("Checkpointed");
    expect(streaming).toContain("txn-42");
    expect(streaming).not.toContain("Lagging");
    expect(streaming).toContain("https://source.example.test / production");
    expect(streaming).toContain("1,250");
    expect(streaming).toContain("42");
    expect(streaming).toContain("18");
    expect(streaming).not.toContain("Mirror error:");

    const pending = renderToStaticMarkup(
      <MirrorPanel
        mirror={{ ...baseMirror, state: "bootstrapping", hasCursor: false, lastSyncedAt: null }}
        now={now}
      />,
    );
    expect(pending).toContain("No sync yet");
    expect(pending).toContain("Pending");
    expect(pending).toContain("Initial baseline export in progress");

    const failed = renderToStaticMarkup(
      <MirrorPanel
        mirror={{ ...baseMirror, state: "failed", lastError: "resume_refused_rebaseline_required" }}
        now={now}
      />,
    );
    expect(failed).toContain("Mirror error: resume_refused_rebaseline_required");
    expect(failed).toContain('data-tone="destructive"');
  });

  it("gates the promote button by canPromote on mirrored dataset rows", () => {
    const { queryClient, api } = harness();
    const dataset = { name: "replica", aclMode: "private", description: null, mirror: baseMirror };
    const renderRow = (canPromote: boolean) =>
      renderToStaticMarkup(
        <QueryClientProvider client={queryClient}>
          <DatasetRow
            api={api}
            queryClient={queryClient}
            project="p1"
            dataset={dataset}
            canPromote={canPromote}
            now={Date.parse("2026-12-20T01:05:00Z")}
          />
        </QueryClientProvider>,
      );

    const allowed = renderRow(true);
    expect(allowed).toContain("Read-only replica");
    expect(allowed).toContain("Promote to writable");
    expect(allowed).toContain("Before promoting");

    const denied = renderRow(false);
    expect(denied).toContain("Read-only replica");
    expect(denied).not.toContain("Promote to writable");
    expect(denied).not.toContain("Before promoting");
  });
});

describe("promoting a mirror replica", () => {
  it("asks for confirmation, submits dataset.mirror.promote, and invalidates datasets", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request.mockResolvedValueOnce(refused({ confirmation: promoteQuestion })).mockResolvedValueOnce(
      success({
        dataset: "replica",
        previousState: "streaming",
        documentsSynced: 1250,
        transactionsSynced: 42,
      }),
    );
    const options = promoteMirror(api, queryClient);
    const target = { project: "p1", dataset: "replica", force: false };
    expect(await run(queryClient, options, target)).toEqual({
      kind: "confirm",
      question: promoteQuestion,
    });
    expect(invalidatedReads(queryClient)).toEqual([]);

    const confirm = answer(promoteQuestion, "replica");
    expect(await run(queryClient, options, { ...target, confirm })).toEqual({ kind: "done" });
    expect(new URL(request.mock.calls[1]?.[0].url ?? "").pathname).toBe(
      "/console/api/v1/commands/dataset.mirror.promote",
    );
    expect(await request.mock.calls[1]?.[0].json()).toEqual({
      input: target,
      confirm: { subject: "replica", identity: promoteQuestion.identity },
    });
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "datasetList"]);
  });
});
