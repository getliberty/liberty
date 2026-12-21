import { MutationCache, QueryCache, QueryClient } from "@tanstack/react-query";
import * as v from "valibot";
import { createClient, createConfig } from "@/generated/client";
import type { ConsoleConfirmationNeeded, ConsoleRefusal } from "@/generated/types.gen";
import { vConsoleConfirmationNeeded, vConsoleRefusal } from "@/generated/valibot.gen";

import { sessionHeader, transport } from "./transport";

type AccessStatus = 401 | 403;

export class ConsoleError extends Error {
  constructor(
    readonly status: number | undefined,
    message: string,
    readonly requestId?: string,
  ) {
    super(message);
  }
}

/**
 * A refusal the person can act on: a 409 confirmation question or refusal, or a 400 naming the
 * value the server refused, each with its message.
 */
export class ConsoleRefused extends ConsoleError {
  constructor(
    readonly answer: ConsoleConfirmationNeeded | ConsoleRefusal,
    status = 409,
  ) {
    super(status, "confirmation" in answer ? "Confirmation required" : answer.message);
  }
}

export function diagnostic(message: string, error: unknown) {
  return error instanceof ConsoleError && error.requestId
    ? `${message} Request ID ${error.requestId}`
    : message;
}

const vRefusal = v.union([vConsoleConfirmationNeeded, vConsoleRefusal]);

function failure(response?: Response) {
  const status = response?.status;
  if (status === 401 || status === 403) {
    return new ConsoleError(status, "Console access is no longer available");
  }
  if (response?.ok) return new ConsoleError(status, "Invalid console response");
  // Only surface server UUIDs, never arbitrary header or proxy error text.
  const id = response?.headers.get("x-request-id");
  const requestId =
    status && status >= 500 && id && v.is(v.pipe(v.string(), v.uuid()), id) ? id : undefined;
  return new ConsoleError(status, "Could not load console data", requestId);
}

async function refusal(response: Response) {
  let body: unknown;
  try {
    body = await response.json();
  } catch {
    // An unreadable 409, or a 400 without a body, becomes the typed generic error.
    return failure(response);
  }
  const parsed = v.safeParse(vRefusal, body);
  return parsed.success ? new ConsoleRefused(parsed.output, response.status) : failure(response);
}

/** An authenticated lifetime owns the HTTP client, its in-memory cache and its requests. */
export function createSession(
  origin: string,
  stamp: string,
  send: (request: Request) => Promise<Response>,
  onAccessLost: (status: AccessStatus) => void,
) {
  let active = true;
  const lifetime = new AbortController();
  function dispose() {
    active = false;
    lifetime.abort(new ConsoleError(undefined, "Session ended"));
    queryClient.clear();
  }
  function onError(error: Error) {
    if (!active || !(error instanceof ConsoleError)) return;
    if (error.status === 401 || error.status === 403) {
      dispose();
      onAccessLost(error.status);
    }
  }

  const queryClient = new QueryClient({
    queryCache: new QueryCache({ onError }),
    mutationCache: new MutationCache({ onError }),
    defaultOptions: {
      queries: {
        staleTime: 15_000,
        retry: false,
        refetchOnWindowFocus: "always",
        // Only a view with nothing to show gives way to the error page. A failed refresh keeps
        // it, and what only it holds (a one-time secret, a draft): `RefreshNotice` reports it.
        throwOnError: (_error, query) => query.state.data === undefined,
      },
      // Attempt once now. A disconnected browser must never replay a write on reconnect.
      mutations: { networkMode: "always", retry: false, gcTime: 0 },
    },
  });
  const api = createClient(
    createConfig({
      baseUrl: origin,
      ...transport,
      parseAs: "json",
      fetch: async (input, init) => {
        if (!active) throw new Error("Session ended");
        const request = input instanceof Request && !init ? input : new Request(input, init);
        // Ending the session aborts every request in flight, reads and writes alike.
        const signal = AbortSignal.any([request.signal, lifetime.signal]);
        return send(new Request(request, { signal }));
      },
    }),
  );

  api.interceptors.response.use(async (response) => {
    // A login in another tab replaces the shared cookie, even on a refused read.
    const received = response.headers.get(sessionHeader);
    if ((received !== null || response.ok) && received !== stamp) {
      throw new ConsoleError(401, "Console access changed");
    }
    if (response.status === 409 || response.status === 400) throw await refusal(response);
    // The generated client bypasses response validation for empty responses.
    if (response.status !== 200 || response.headers.get("content-length") === "0") {
      throw failure(response);
    }
    return response;
  });
  // API bodies, validator diagnostics and stack traces can contain private data.
  api.interceptors.error.use((error, response) =>
    error instanceof ConsoleError ? error : failure(response),
  );
  return { api, queryClient, dispose };
}

export type Session = ReturnType<typeof createSession>;
