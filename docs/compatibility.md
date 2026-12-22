# Which Sanity workflows does Liberty cover?

Start with a project dataset. Liberty serves GROQ, document reads and writes,
listeners and dataset assets. Check the API date, perspective and permissions
your application uses before migrating. A passing test covers its specific
request or workflow. It cannot certify every application.

Liberty is an independent project. It is not affiliated with or endorsed by
Sanity.

## Reading the scores

The [README](../README.md#upstream-compatibility) shows both the scoped result
and the full count for each [pinned suite](../conformance/upstream.toml).
The full count includes expected failures and upstream skips. The scoped count
uses the following rules, even if a future regression lowers the score.

| Suite | Included in the scoped count | Exclusions |
| --- | --- | --- |
| GROQ | Every pinned case | None |
| Studio | All runnable end-to-end workflows | Upstream skip, fixme and expected-failure annotations |
| Image URL | Dataset paths and transform queries within the hosted CDN’s focal point range | Canvas, Media Library and out-of-range focal points |
| Client integration | Live client requests to the local project and dataset APIs | Media Library and Agent Actions |
| Client unit | Full count only | No separate scoped score |

The image suite checks URL parsing and round trips. It doesn’t compare the
rendered pixels. Two builder examples emit `fp-x=10&fp-y=20`. Both coordinates
must be between 0 and 1. The [recorded CDN response](../conformance/fixtures/oracle/cdn-focal-point.json)
shows why Liberty rejects these URLs. See the [image cases](../conformance/expectations/image-url.toml)
and [integration cases](../conformance/expectations/client-integration.toml).

## Client unit tests

The harness replays requests from the SDK’s mocked tests against Liberty.
The [snapshot](../conformance/coverage/client-unit.snap) splits the 310
expected failures into two groups.

- **256 deferred cases** exercise resource-specific requests such as Canvas,
  Media Library and Dashboards, or services such as Agent Actions, Context
  and Functions. A deferred case is an open compatibility gap.
- **54 cases** expect mock responses that differ from recorded hosted behavior.
  The table links to the API probes used to classify those requests.

| Request | Cases | Hosted response in the probe |
| --- | ---: | --- |
| [Document actions on an older API version](../conformance/fixtures/oracle/document-actions.json) | 35 | 404 |
| [Patch a missing document](../conformance/fixtures/oracle/patch-missing-document.json) | 15 | 404 |
| [Stack perspectives on an older API version](../conformance/fixtures/oracle/query-perspective-list.json) | 2 | 400 |
| [Live events on the global host](../conformance/fixtures/oracle/live-events-global.json) | 1 | 400 |
| [POST to a project by ID](../conformance/fixtures/oracle/project-post.json) | 1 | 404 |

Check the [individual expectations](../conformance/expectations/client-unit.toml)
and [replay a case locally](verification.md#replay-a-compatibility-case).
A previously expected failure that starts passing also requires review.
