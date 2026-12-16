import type { GenericSchema } from "valibot";

type Rule = { readonly type: string; readonly requirement?: unknown };

const utf8 = new TextEncoder();

/** UTF-8 byte length of `value`, agreeing with Rust's `str::len()`. */
export function utf8Bytes(value: string): number {
  return utf8.encode(value).length;
}

/**
 * The longest text a generated schema takes: the `maxLength` of the server's contract, so a form
 * states the limit without a copy of it. Undefined when the schema sets none.
 */
export function maxLengthOf(schema: GenericSchema): number | undefined {
  const rules: readonly Rule[] = "pipe" in schema ? (schema.pipe as readonly Rule[]) : [];
  const limit = rules.find(({ type }) => type === "max_length")?.requirement;
  return typeof limit === "number" ? limit : undefined;
}

/**
 * Whether `value` fits the schema's byte limit (`utf8Bytes <= maxLength`). Server validators such
 * as `EmailAddress`, `CorsOrigin` and `TargetUrl` bound UTF-8 bytes rather than UTF-16 code units.
 */
export function fitsBytes(schema: GenericSchema, value: string): boolean {
  const limit = maxLengthOf(schema);
  return limit === undefined || utf8Bytes(value) <= limit;
}
