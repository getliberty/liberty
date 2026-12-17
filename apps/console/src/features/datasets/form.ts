import { is } from "valibot";
import type {
  DatasetCreate,
  DatasetEdit,
  DatasetFork,
  DatasetListed,
  DatasetVisibility,
} from "@/generated/types.gen";
import { vDatasetCreate, vDatasetFork, vDatasetVisibility } from "@/generated/valibot.gen";

/** The visibilities the server accepts, from its contract. */
export const visibilities: readonly DatasetVisibility[] = vDatasetVisibility.options.map(
  ({ literal }) => literal,
);
export const visibilityTitles: Record<DatasetVisibility, { label: string; hint: string }> = {
  public: { label: "Public", hint: "Anyone can read published documents." },
  private: { label: "Private", hint: "Only members and authorized tokens can read documents." },
};

/** `embeddings` indexes the new dataset for semantic search; `projection` narrows what is indexed. */
export type DatasetDraft = {
  name: string;
  visibility: string;
  description: string;
  embeddings: boolean;
  projection: string;
};
export type DatasetErrors = Partial<Record<"name", string>>;
export type DatasetCheck =
  { ok: true; input: DatasetCreate } | { ok: false; errors: DatasetErrors };

export const serverFields: Partial<Record<string, keyof DatasetErrors>> = {
  dataset: "name",
};

/** Checks a new dataset against the contract's name rule, as a hint; the server decides. */
export function checkDataset(project: string, draft: DatasetDraft): DatasetCheck {
  const name = draft.name.trim();
  if (!name) return { ok: false, errors: { name: "Enter a name, such as staging." } };
  if (!is(vDatasetCreate.entries.dataset, name)) {
    return {
      ok: false,
      errors: {
        name: "Start with a lowercase letter or digit, then use letters, digits, _ or -.",
      },
    };
  }
  const description = draft.description.trim();
  const projection = draft.projection.trim();
  return {
    ok: true,
    input: {
      project,
      dataset: name,
      ...offered(draft.visibility),
      ...(description ? { description } : {}),
      ...(draft.embeddings && { embeddings: { enabled: true, ...(projection && { projection }) } }),
    },
  };
}

/** `acl_mode` for a visibility the server offers; nothing, so the server keeps it, otherwise. */
function offered(visibility: string): Pick<DatasetCreate, "acl_mode"> {
  const chosen = visibilities.find((option) => option === visibility);
  return chosen ? { acl_mode: chosen } : {};
}

/**
 * An edit names only what changes: absent keeps a field, `null` removes the description. The
 * draft starts from the dataset as listed; an emptied description removes it.
 */
export type EditDraft = { visibility: string; description: string };
export type EditCheck = { ok: true; input: DatasetEdit } | { ok: false; error: string };

/** A dataset as the list shows it to someone who may edit it, current description included. */
export type Editable = { name: string; aclMode: string; description: string | null };

export function editDraft(dataset: Editable): EditDraft {
  return { visibility: dataset.aclMode, description: dataset.description ?? "" };
}

export function checkEdit(project: string, dataset: Editable, draft: EditDraft): EditCheck {
  const description = draft.description.trim();
  const input: DatasetEdit = {
    project,
    dataset: dataset.name,
    ...(draft.visibility !== dataset.aclMode && offered(draft.visibility)),
    ...(description !== (dataset.description ?? "").trim() && { description: description || null }),
  };
  if (!("acl_mode" in input) && !("description" in input)) {
    return { ok: false, error: "Choose another visibility or change the description." };
  }
  return { ok: true, input };
}

/** The dataset if the list showed its description, which it does only to who may edit it. */
export function editable(dataset: DatasetListed): Editable | undefined {
  const { description } = dataset;
  return description === undefined ? undefined : { ...dataset, description };
}

export type ForkPointKind = "head" | "time" | "revision";
export type ForkDraft = {
  target: string;
  visibility: string;
  pointKind: ForkPointKind;
  atTime: string;
  atRevision: string;
  description: string;
};
export type ForkErrors = Partial<Record<"target" | "atTime" | "atRevision", string>>;
export type ForkCheck = { ok: true; input: DatasetFork } | { ok: false; errors: ForkErrors };

export const forkServerFields: Partial<Record<string, keyof ForkErrors>> = {
  target: "target",
  atTime: "atTime",
  atRevision: "atRevision",
};

export function forkDraft(sourceAclMode: string): ForkDraft {
  return {
    target: "",
    visibility: sourceAclMode,
    pointKind: "head",
    atTime: "",
    atRevision: "",
    description: "",
  };
}

/** Validates a dataset fork form against the generated server contract. */
export function checkFork(
  project: string,
  source: string,
  sourceAclMode: string,
  draft: ForkDraft,
): ForkCheck {
  const target = draft.target.trim();
  if (!target) return { ok: false, errors: { target: "Enter a target dataset name." } };
  if (!is(vDatasetFork.entries.target, target)) {
    return {
      ok: false,
      errors: {
        target: "Start with a lowercase letter or digit, then use letters, digits, _ or -.",
      },
    };
  }
  if (target === source) {
    return { ok: false, errors: { target: "Target dataset must differ from the source dataset." } };
  }
  const timePoint = checkForkPoint(draft);
  if (!timePoint.ok) return timePoint;
  const description = draft.description.trim();
  const chosenVisibility = visibilities.find((option) => option === draft.visibility);
  return {
    ok: true,
    input: {
      project,
      source,
      target,
      ...(chosenVisibility && chosenVisibility !== sourceAclMode
        ? { aclMode: chosenVisibility }
        : {}),
      ...(description ? { description } : {}),
      ...timePoint.fields,
    },
  };
}

const RFC3339_TIMESTAMP = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$/;

function checkForkPoint(
  draft: ForkDraft,
):
  | { ok: true; fields: Pick<DatasetFork, "atTime" | "atRevision"> }
  | { ok: false; errors: ForkErrors } {
  if (draft.pointKind === "time") {
    const atTime = draft.atTime.trim();
    if (!atTime || !RFC3339_TIMESTAMP.test(atTime) || Number.isNaN(Date.parse(atTime))) {
      return { ok: false, errors: { atTime: "Enter a valid UTC RFC 3339 timestamp." } };
    }
    return { ok: true, fields: { atTime } };
  }
  if (draft.pointKind === "revision") {
    const atRevision = draft.atRevision.trim();
    if (!atRevision || /\s/.test(atRevision)) {
      return { ok: false, errors: { atRevision: "Enter a transaction id without spaces." } };
    }
    return { ok: true, fields: { atRevision } };
  }
  return { ok: true, fields: {} };
}
