import type { UseMutationOptions } from "@tanstack/react-query";
import { ConsoleError, ConsoleRefused, diagnostic } from "@/app/session";
import type { Client } from "@/generated/client";
import { groqExplain } from "@/generated/sdk.gen";
import type { GroqExplain, GroqExplainResult } from "@/generated/types.gen";

export type ParamsParse =
  { ok: true; params: Record<string, unknown> } | { ok: false; error: string };

/** Parses optional JSON `$params` text into a plain object keyed without `$`. */
export function parseParamsJson(raw: string): ParamsParse {
  const trimmed = raw.trim();
  if (!trimmed) return { ok: true, params: {} };
  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return {
      ok: false,
      error: 'Enter a valid JSON object for parameters, such as {"type": "post"}.',
    };
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    return {
      ok: false,
      error: 'Parameters must be a JSON object, such as {"type": "post"}.',
    };
  }
  return { ok: true, params: parsed as Record<string, unknown> };
}

/** Formats microsecond execution latency crisply (`0.42 ms` sub-ms, rounded ms above 10 ms). */
export function formatLatency(elapsedUs: number): string {
  const ms = elapsedUs / 1000;
  if (ms < 10) return `${ms.toFixed(2)} ms`;
  if (ms < 100) return `${ms.toFixed(1)} ms`;
  return `${Math.round(ms)} ms`;
}

/** Summarises the shape and count of an evaluated GROQ result. */
export function resultSummary(value: unknown): string {
  if (Array.isArray(value)) {
    return value.length === 1 ? "1 item" : `${value.length} items`;
  }
  if (value === null) return "null";
  if (typeof value === "object") return "1 object";
  return typeof value;
}

/** Runs `groq.explain` through the generated Console client. */
export function runGroqExplain(
  api: Client,
): UseMutationOptions<GroqExplainResult, Error, GroqExplain> {
  return {
    mutationFn: async (body) => {
      const { data } = await groqExplain({ client: api, body, throwOnError: true });
      return data.result;
    },
  };
}

/** User-facing message when `groq.explain` fails. */
export function explainErrorMessage(error: unknown): string {
  if (error instanceof ConsoleRefused) {
    return "confirmation" in error.answer ? error.message : error.answer.message;
  }
  if (!(error instanceof ConsoleError)) return "Could not run the GROQ query. Try again.";
  switch (error.status) {
    case 400:
      return "Invalid GROQ query or parameters. Check the syntax and try again.";
    case 404:
      return "Dataset not found or you lack direct project access to query it.";
    case 413:
      return "The request is too large. Shorten the query or reduce the parameter data.";
    case 429:
      return "Too many requests. Wait before running this query again.";
    case 401:
    case 403:
      return "Console access is no longer available.";
    case 503:
      return diagnostic("The server is temporarily busy or unavailable. Try again shortly.", error);
    case 504:
      return diagnostic(
        "The query timed out before finishing. Narrow the filter or limit the result.",
        error,
      );
    default:
      return diagnostic("Could not evaluate the GROQ query. Try again.", error);
  }
}
