import { QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { ConsoleError } from "@/app/session";
import { answer } from "@/features/confirm/confirm";
import { createDataset, deleteDataset, editDataset } from "@/features/datasets/commands";
import { DatasetRow } from "@/features/datasets/dataset-row";
import { checkDataset, checkEdit, editDraft, visibilities } from "@/features/datasets/form";
import { VisibilitySelect } from "@/features/datasets/visibility-select";
import { writeMessage } from "@/features/writes";
import { bare } from "./markup";
import { harness, planned, refused, run, success } from "./query-harness";
import { invalidatedReads, planOf, seedReads } from "./write-harness";

const staging = { name: "staging", aclMode: "public", description: null };
const plan = planOf("dataset.create", "staging", { dataset: "staging", aclMode: "private" });
const question = {
  command: "dataset.delete",
  subject: "staging",
  place: "p1/staging",
  identity: "created:1734393600000000",
};
const keep = { visibility: "public", description: "" } as const;
const fresh = {
  name: "",
  visibility: "public",
  description: "",
  embeddings: false,
  projection: "",
} as const;

describe("dataset form validation", () => {
  it("offers the contract's visibilities", () => {
    expect(visibilities).toEqual(["public", "private"]);
  });

  it("accepts a trimmed name and sends a description only when given", () => {
    const draft = { ...fresh, name: " staging ", visibility: "private" } as const;
    expect(checkDataset("p1", draft)).toEqual({
      ok: true,
      input: { project: "p1", dataset: "staging", acl_mode: "private" },
    });
    expect(checkDataset("p1", { ...draft, description: " QA " })).toMatchObject({
      input: { description: "QA" },
    });
  });

  it.each(["", "  ", "Staging", "-staging", "with space", "x".repeat(66)])(
    "rejects the name %j before any request",
    (name) => {
      const check = checkDataset("p1", { ...fresh, name });
      expect(check.ok).toBe(false);
    },
  );

  it("sends embeddings only when chosen, with a projection when given", () => {
    const draft = { ...fresh, name: "search", projection: " {title} " };
    expect(checkDataset("p1", draft)).toEqual({
      ok: true,
      input: { project: "p1", dataset: "search", acl_mode: "public" },
    });
    expect(checkDataset("p1", { ...draft, embeddings: true })).toMatchObject({
      input: { embeddings: { enabled: true, projection: "{title}" } },
    });
    expect(checkDataset("p1", { ...draft, embeddings: true, projection: "" })).toMatchObject({
      input: { embeddings: { enabled: true } },
    });
  });

  it("names only what an edit changes, starting from the listed description", () => {
    expect(editDraft({ ...staging, description: "QA" })).toEqual({
      visibility: "public",
      description: "QA",
    });
    expect(checkEdit("p1", staging, keep)).toEqual({
      ok: false,
      error: "Choose another visibility or change the description.",
    });
    expect(checkEdit("p1", staging, { ...keep, visibility: "private" })).toEqual({
      ok: true,
      input: { project: "p1", dataset: "staging", acl_mode: "private" },
    });
    expect(checkEdit("p1", staging, { ...keep, description: " notes " })).toEqual({
      ok: true,
      input: { project: "p1", dataset: "staging", description: "notes" },
    });
    const described = { ...staging, description: "notes" };
    expect(checkEdit("p1", described, { ...keep, description: "notes " }).ok).toBe(false);
    expect(checkEdit("p1", described, keep)).toEqual({
      ok: true,
      input: { project: "p1", dataset: "staging", description: null },
    });
  });

  it("keeps a mode the console does not offer unless another is chosen", () => {
    const custom = { name: "legacy", aclMode: "custom", description: null };
    const draft = { ...keep, visibility: "custom", description: "notes" };
    expect(checkEdit("p1", custom, draft)).toEqual({
      ok: true,
      input: { project: "p1", dataset: "legacy", description: "notes" },
    });
    expect(checkEdit("p1", custom, { ...draft, visibility: "private" })).toMatchObject({
      input: { acl_mode: "private" },
    });
    const markup = renderToStaticMarkup(<VisibilitySelect value="custom" onChange={() => {}} />);
    expect(markup).toContain('<option value="custom" selected="">Keep custom</option>');
  });
});

describe("creating and editing", () => {
  it("plans first, then creates and rereads the datasets and activity only", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request
      .mockResolvedValueOnce(planned(plan))
      .mockResolvedValueOnce(success({ name: "staging", aclMode: "private" }));
    const options = createDataset(api, queryClient);
    const input = { project: "p1", dataset: "staging", acl_mode: "private" } as const;
    expect(await run(queryClient, options, { input, dryRun: true })).toEqual({
      kind: "planned",
      plan,
    });
    expect(invalidatedReads(queryClient)).toEqual([]);
    expect(await request.mock.calls[0]?.[0].json()).toEqual({ input, dryRun: true });
    expect(await run(queryClient, options, { input, dryRun: false })).toEqual({
      kind: "created",
      dataset: { name: "staging", aclMode: "private" },
    });
    expect(new URL(request.mock.calls[1]?.[0].url ?? "").pathname).toBe(
      "/console/api/v1/commands/dataset.create",
    );
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "datasetList"]);
  });

  it("sends an edit without the fields it keeps", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    const edited = { name: "staging", aclMode: "public", description: null };
    request.mockResolvedValueOnce(success(edited));
    const input = { project: "p1", dataset: "staging", description: null };
    expect(await run(queryClient, editDataset(api, queryClient), { input, dryRun: false })).toEqual(
      { kind: "edited", dataset: edited },
    );
    expect(await request.mock.calls[0]?.[0].json()).toEqual({ input, dryRun: false });
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "datasetList"]);
  });

  it("shows a taken name as the server words it", async () => {
    const { queryClient, api, request } = harness();
    const message = "a dataset with this name already exists";
    request.mockResolvedValueOnce(refused({ code: "conflict", message }));
    const failed = run(queryClient, createDataset(api, queryClient), {
      input: { project: "p1", dataset: "production" },
      dryRun: true,
    });
    expect(writeMessage(await failed.catch((error: unknown) => error))).toBe(message);
  });

  it.each([
    [new ConsoleError(400, "x"), "The server refused these values. Check them and try again."],
    [new ConsoleError(404, "x"), "Not found or not permitted."],
    [new ConsoleError(429, "x"), "Too many attempts. Wait before trying again."],
  ])("explains a refused write", (error, message) => {
    expect(writeMessage(error)).toBe(message);
  });
});

describe("deleting a dataset", () => {
  it("asks first, then sends the typed name with the question's identity", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request
      .mockResolvedValueOnce(refused({ confirmation: question }))
      .mockResolvedValueOnce(success("deleted"));
    const options = deleteDataset(api, queryClient);
    const target = { project: "p1", dataset: "staging" };
    expect(await run(queryClient, options, target)).toEqual({ kind: "confirm", question });
    expect(invalidatedReads(queryClient)).toEqual([]);
    const confirm = answer(question, " staging ");
    expect(await run(queryClient, options, { ...target, confirm })).toEqual({ kind: "done" });
    expect(await request.mock.calls[1]?.[0].json()).toEqual({
      input: target,
      confirm: { subject: "staging", identity: question.identity },
    });
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "datasetList"]);
  });

  it("reports a stale answer, deletes nothing and rereads the list", async () => {
    const { queryClient, api, request } = harness();
    seedReads(queryClient);
    request.mockResolvedValueOnce(refused({ code: "confirmationStale", message: "changed" }));
    const outcome = await run(queryClient, deleteDataset(api, queryClient), {
      project: "p1",
      dataset: "staging",
      confirm: answer(question, "staging"),
    });
    expect(outcome).toEqual({ kind: "stale" });
    expect(invalidatedReads(queryClient)).toEqual(["auditList", "datasetList"]);
  });

  it("lists a dataset with its visibility, description, an edit and a delete", () => {
    const { queryClient, api } = harness();
    const row = (dataset: { name: string; aclMode: string; description?: string | null }) =>
      renderToStaticMarkup(
        <QueryClientProvider client={queryClient}>
          <DatasetRow api={api} queryClient={queryClient} project="p1" dataset={dataset} />
        </QueryClientProvider>,
      );
    const markup = row({ ...staging, description: "QA notes" });
    const deletion = '<button type="button" data-variant="destructive-ghost">Delete</button>';
    expect(bare(markup)).toContain(
      '<td><span>staging</span><span>QA notes</span></td><td><span aria-hidden="true">Visibility</span><span data-tone="warning">public</span>',
    );
    expect(markup).toContain(">Edit</button>");
    expect(bare(markup)).toContain(deletion);
    // The list leaves the description out for who may not edit the dataset.
    const hidden = row({ name: "staging", aclMode: "public" });
    expect(hidden).not.toContain(">Edit</button>");
    expect(bare(hidden)).toContain(deletion);
  });
});
