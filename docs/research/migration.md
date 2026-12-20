# Schema and data migration checks

## Migration blocks

The store tests verify the original migration ranges below. Leave applied
migrations intact. New migrations use consecutive numbers starting at 0100.

| Block | First | Last |
|---|---|---|
| M0–M4 (merged before the rule) | 0001 | 0006 |
| M2 write path | 0007 | 0009 |
| M5 history, releases, access | 0010 | 0019 |
| Management plane | 0020 | 0039 |
| M1 (R9) GROQ pushdown | 0040 | 0049 |
| PERF-READ read path | 0050 | 0059 |
| M2 / M5 history reads (W13, W9, M5-H1/H2) | 0070 | 0079 |
| Collaboration stores (Comments v2) | 0080 | 0089 |

## Export and import compatibility

The round-trip probe covers these questions. They describe the scope of the
probe, without claiming verified support for any particular behavior.

| ID | Question |
|---|---|
| MIG-1 | Does the hosted import keep `_createdAt` and `_updatedAt` (on create and after its patch passes)? It compares `migration/round-trip` with `migration/export`. |
| MIG-2 | What `_rev` does an imported document get, and how are the import's transactions shaped? |
| MIG-3 | Do asset ids survive an export and a hosted import? |
| MIG-4 | Do asset `metadata` and the asset fields (`label`, `title`, `description`, `creditLine`, `source`, `altText`) survive? |
| MIG-5 | Does a document's key order survive? |
| MIG-6 | Which `_.` documents does an export hold (releases, variants, groups), and which does the hosted import write? |
| MIG-7 | Does a downloaded asset's hash ever differ from its id (an SVG sanitized on upload)? |
| MIG-8 | What does a raw export hold for asset documents (`url`, `path`, fields)? |
