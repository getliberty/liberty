import { is } from "valibot";
import { fitsBytes, maxLengthOf } from "@/features/contract";
import type {
  HookCreate,
  HookHeader,
  HookHook,
  HookHttpMethod,
  HookOperation,
  HookUpdate,
} from "@/generated/types.gen";
import { vHookCreate, vHookHeader, vHookHttpMethod, vHookOperation } from "@/generated/valibot.gen";

/** What fires a webhook, from the server's contract. */
export const triggers: readonly HookOperation[] = vHookOperation.options.map(
  ({ literal }) => literal,
);
export type Trigger = HookOperation;
export const triggerTitles: Record<Trigger, string> = {
  create: "Create",
  update: "Update",
  delete: "Delete",
};

/** The delivery methods the server accepts, from its contract; POST is its default. */
export const methods: readonly HookHttpMethod[] = vHookHttpMethod.options.map(
  ({ literal }) => literal,
);

/** Every dataset of the project, as the server spells it. */
export const everyDataset = "*";

/** The API version a new webhook reads its filter and projection in, as Sanity's own default. */
export const defaultApiVersion = "v2021-03-25";

/**
 * A webhook as the form edits it. `secret` is a new signing secret (empty: none for a new hook,
 * unchanged for an existing one); `removeSecret` makes an existing hook unsigned.
 */
export type HookDraft = {
  name: string;
  description: string;
  url: string;
  dataset: string;
  on: readonly Trigger[];
  filter: string;
  projection: string;
  includeDrafts: boolean;
  includeAllVersions: boolean;
  httpMethod: string;
  apiVersion: string;
  headers: HookHeader[];
  secret: string;
  removeSecret: boolean;
};
export type HookField = "name" | "url" | "dataset" | "on" | "apiVersion" | "headers" | "secret";
export type HookErrors = Partial<Record<HookField, string>>;

export const blankDraft: HookDraft = {
  name: "",
  description: "",
  url: "",
  dataset: everyDataset,
  on: [...triggers],
  filter: "",
  projection: "",
  includeDrafts: false,
  includeAllVersions: false,
  httpMethod: "POST",
  apiVersion: defaultApiVersion,
  headers: [],
  secret: "",
  removeSecret: false,
};

/** The form's starting point for an existing webhook: its settings, never its secret. */
export function draftOf(hook: HookHook): HookDraft {
  return {
    name: hook.name,
    description: hook.description ?? "",
    url: hook.url,
    dataset: hook.dataset,
    on: triggers.filter((trigger) => hook.rule.on.includes(trigger)),
    filter: hook.rule.filter ?? "",
    projection: hook.rule.projection ?? "",
    includeDrafts: hook.includeDrafts,
    includeAllVersions: hook.includeAllVersions,
    httpMethod: hook.httpMethod,
    apiVersion: hook.apiVersion,
    headers: hook.headers,
    secret: "",
    removeSecret: false,
  };
}

const rules = vHookCreate.entries;

/**
 * Hints before any request, by the server's contract (the generated schema of `hook.create`); the
 * server checks every value again, its reach included.
 */
export function checkDraft(draft: HookDraft): HookErrors {
  const errors: HookErrors = {};
  const name = draft.name.trim();
  if (!name) errors.name = "Enter a name, such as Rebuild site.";
  else if (!is(rules.name, name))
    errors.name = `Use at most ${maxLengthOf(rules.name)} characters.`;
  const url = draft.url.trim();
  if (!fitsBytes(rules.url, url)) {
    errors.url = `Use at most ${maxLengthOf(rules.url)} bytes for the URL.`;
  } else if (!is(rules.url, url)) {
    errors.url = "Enter an http or https address, such as https://example.com/hooks.";
  }
  if (!is(rules.dataset, draft.dataset.trim())) {
    errors.dataset = "Choose a dataset, or every dataset.";
  }
  if (!is(rules.rule.entries.on, draft.on)) errors.on = "Choose at least one change.";
  if (!is(rules.api_version, draft.apiVersion.trim())) {
    errors.apiVersion = "Use v1, vX or vYYYY-MM-DD.";
  }
  if (draft.headers.some(({ name }) => !is(vHookHeader.entries.name, name.trim()))) {
    errors.headers = "Header names use letters, digits and -.";
  }
  return errors;
}

function rule(draft: HookDraft) {
  const filter = draft.filter.trim();
  const projection = draft.projection.trim();
  return { on: [...draft.on], filter: filter || null, projection: projection || null };
}

function headers(draft: HookDraft): HookHeader[] {
  return draft.headers.map(({ name, value }) => ({ name: name.trim(), value }));
}

/** A new webhook in `project`; its secret is sent only when given. */
export function createInput(project: string, draft: HookDraft): HookCreate {
  const description = draft.description.trim();
  const httpMethod = methods.find((method) => method === draft.httpMethod);
  return {
    project,
    name: draft.name.trim(),
    url: draft.url.trim(),
    dataset: draft.dataset.trim(),
    ...(httpMethod && { http_method: httpMethod }),
    api_version: draft.apiVersion.trim(),
    rule: rule(draft),
    include_drafts: draft.includeDrafts,
    include_all_versions: draft.includeAllVersions,
    headers: headers(draft),
    ...(description && { description }),
    ...(draft.secret && { secret: draft.secret }),
  };
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** The edit of `hook`: only what changed, so an untouched secret and headers stay as stored. */
export function updateInput(hook: HookHook, draft: HookDraft): HookUpdate {
  const was = createInput(hook.project, draftOf(hook));
  const now = createInput(hook.project, draft);
  const input: HookUpdate = { project: hook.project, hook: hook.id };
  if (now.name !== was.name) input.name = now.name;
  if (now.description !== was.description) input.description = now.description ?? null;
  if (now.url !== was.url) input.url = now.url;
  if (now.dataset !== was.dataset) input.dataset = now.dataset;
  if (now.http_method !== was.http_method) input.http_method = now.http_method;
  if (now.api_version !== was.api_version) input.api_version = now.api_version;
  if (!same(now.rule, was.rule)) input.rule = now.rule;
  if (now.include_drafts !== was.include_drafts) input.include_drafts = now.include_drafts;
  if (now.include_all_versions !== was.include_all_versions) {
    input.include_all_versions = now.include_all_versions;
  }
  if (!same(now.headers, was.headers)) input.headers = now.headers ?? [];
  if (draft.removeSecret) input.secret = null;
  else if (draft.secret) input.secret = draft.secret;
  return input;
}

/** The number of settings an edit changes: none means there is nothing to review. */
export function changedSettings(input: HookUpdate) {
  return Object.keys(input).filter((key) => key !== "project" && key !== "hook").length;
}

/** The form field each refused input field belongs to; a refused rule shows with the form. */
export const serverFields: Partial<Record<string, HookField>> = {
  name: "name",
  url: "url",
  dataset: "dataset",
  api_version: "apiVersion",
  headers: "headers",
  secret: "secret",
};
