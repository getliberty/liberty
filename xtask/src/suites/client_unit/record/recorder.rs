//! The request recorder: two vitest setup files and the wrapper config that
//! adds them around `@sanity/client`'s own `vitest.config.ts` setup files (no
//! upstream file is edited). They are generated into the checkout, next to
//! the upstream config, because vitest resolves a config's paths from its
//! own directory.
//!
//! - The first, [`ANSWERS_FILE`], runs before the upstream setup imports
//!   `get-it/mock`: it wraps `createMockFetch` (through `vi.mock`, since
//!   `test/helpers/mockFetch.ts` keeps `mock.fetch` in a module variable no
//!   later hook can swap) to note each canned answer, in call order.
//! - The last, [`RECORDER_FILE`], appends one NDJSON line per request the
//!   test sent, in one write per test. Its `afterEach` runs before the
//!   upstream `uninstallMock` (hooks run in stack order).

use camino::{Utf8Path, Utf8PathBuf};

use crate::intercept::{js_literal, write_generated};

/// The wrapper config, next to the upstream `vitest.config.ts`.
pub(in crate::suites::client_unit) const CONFIG_FILE: &str = "vitest.liberty-record.config.ts";
/// The setup file that runs first.
const ANSWERS_FILE: &str = "vitest.liberty-answers.ts";
/// The setup file that runs last.
const RECORDER_FILE: &str = "vitest.liberty-recorder.ts";
/// The variable naming the NDJSON file the recorder appends to.
pub(in crate::suites::client_unit) const OUTPUT_ENV: &str = "LIBERTY_CLIENT_RECORD";

/// Placeholders in [`CONFIG_TEMPLATE`]: the setup files' paths (JSON strings).
const ANSWERS: &str = "__ANSWERS__";
const RECORDER: &str = "__RECORDER__";

/// Keeps the upstream config, puts the two files around its setup files and
/// turns type tests off (they send no request).
const CONFIG_TEMPLATE: &str = r#"// Runs @sanity/client's own mocked tests with the Liberty request recorder.
import { defineConfig, mergeConfig } from "vitest/config";

import upstream from "./vitest.config";

const config = mergeConfig(upstream, defineConfig({ test: { typecheck: { enabled: false } } }));
config.test.setupFiles = [__ANSWERS__, ...[upstream.test?.setupFiles ?? []].flat(), __RECORDER__];

export default config;
"#;

/// Notes the canned answer of every request: its status and, for a 4xx or
/// 5xx, its body (up to 4 KiB; a scripted stream body is only noted as
/// `streamed`, since reading it would drain it), or the transport error the
/// test made the mock throw, with the URL it answered.
const ANSWERS_TEMPLATE: &str = r#"// Notes the canned answer @sanity/client's mocked tests give each request.
import { beforeEach, vi } from "vitest";

type Answer = {
  url: string;
  status: number | null;
  error: string | null;
  body: string | null;
  streamed: boolean;
};
const answers: Answer[] = [];
(globalThis as { __libertyAnswers?: Answer[] }).__libertyAnswers = answers;

vi.mock("get-it/mock", async (importOriginal) => {
  const original = await importOriginal<typeof import("get-it/mock")>();
  return {
    ...original,
    createMockFetch: () => {
      const mock = original.createMockFetch();
      const fetch = mock.fetch;
      mock.fetch = (async (input: Parameters<typeof fetch>[0], init?: Parameters<typeof fetch>[1]) => {
        const answer: Answer = { url: String(input), status: null, error: null, body: null, streamed: false };
        answers.push(answer);
        try {
          const response = await fetch(input, init);
          answer.status = response.status;
          // An error answer's body says whether it is one a server sends. The
          // mock's response is no `Response` (no `clone`): its plain body is a
          // value `text()` can read again; a scripted stream body (a getter)
          // would be drained, so it is only noted.
          if (response.status >= 400) {
            const plain = Object.getOwnPropertyDescriptor(response, "body");
            if (plain && "value" in plain) answer.body = (await response.text()).slice(0, 4096);
            else answer.streamed = true;
          }
          return response;
        } catch (error) {
          answer.error = String(error);
          throw error;
        }
      }) as typeof fetch;
      return mock;
    },
  };
});

beforeEach(() => {
  answers.length = 0;
});
"#;

/// One line per request: the test file (absolute), the full test name, the
/// test's run number in its worker (`run`: tells apart two tests with the
/// same name), the request's ordinal in the test, method, full URL, every
/// header, the body as the mock recorded it (`json`, `text` or `base64`
/// bytes), and the canned answer noted for the same ordinal, if it answered
/// the same URL (`null` otherwise: the answer is then unknown).
const RECORDER_TEMPLATE: &str = r#"// Records every request @sanity/client's mocked tests send.
import { appendFileSync } from "node:fs";
import { afterEach, beforeEach, expect } from "vitest";

import { getActiveMock } from "./test/helpers/mockFetch";

const OUTPUT = process.env.LIBERTY_CLIENT_RECORD;
if (!OUTPUT) throw new Error("LIBERTY_CLIENT_RECORD is not set; run through cargo xtask");

type Answer = {
  url: string;
  status: number | null;
  error: string | null;
  body: string | null;
  streamed: boolean;
};
let run = 0;

beforeEach(() => {
  run += 1;
});

function body(value: unknown): unknown {
  if (value === undefined || value === null) return null;
  if (typeof value === "string") return { kind: "text", value };
  if (value instanceof Uint8Array) return { kind: "base64", value: Buffer.from(value).toString("base64") };
  return { kind: "json", value };
}

afterEach(() => {
  const state = expect.getState();
  const answers = (globalThis as { __libertyAnswers?: Answer[] }).__libertyAnswers ?? [];
  const lines = getActiveMock()
    .getRequests()
    .map((request, ordinal) => {
      const headers: Record<string, string> = {};
      request.headers.forEach((value, key) => {
        headers[key] = value;
      });
      const url = String(request.fullUrl);
      const answer = answers[ordinal];
      return JSON.stringify({
        file: state.testPath,
        test: state.currentTestName,
        run,
        ordinal,
        method: request.method,
        url,
        headers,
        body: body(request.body),
        answer:
          answer && answer.url === url
            ? { status: answer.status, error: answer.error, body: answer.body, streamed: answer.streamed }
            : null,
      });
    });
  if (lines.length > 0) appendFileSync(OUTPUT, lines.join("\n") + "\n");
});
"#;

/// Writes the setup files and their wrapper config into `checkout`; returns
/// the config's path.
pub(in crate::suites::client_unit) fn write(checkout: &Utf8Path) -> anyhow::Result<Utf8PathBuf> {
    write_generated(checkout.join(ANSWERS_FILE), ANSWERS_TEMPLATE)?;
    write_generated(checkout.join(RECORDER_FILE), RECORDER_TEMPLATE)?;
    let config = CONFIG_TEMPLATE
        .replace(ANSWERS, &js_literal(&format!("./{ANSWERS_FILE}"))?)
        .replace(RECORDER, &js_literal(&format!("./{RECORDER_FILE}"))?);
    write_generated(checkout.join(CONFIG_FILE), &config)
}

/// What decides a recording: a new recorder means a new recording.
pub(in crate::suites::client_unit) fn version() -> String {
    crate::upstream::sha256_hex(
        format!("{CONFIG_TEMPLATE}{ANSWERS_TEMPLATE}{RECORDER_TEMPLATE}").as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_recorder_reads_the_variable_it_is_given() {
        assert!(super::RECORDER_TEMPLATE.contains(super::OUTPUT_ENV));
        assert!(super::CONFIG_TEMPLATE.contains(super::RECORDER));
        assert!(super::CONFIG_TEMPLATE.contains(super::ANSWERS));
    }
}
