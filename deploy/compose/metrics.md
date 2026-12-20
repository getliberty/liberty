# Console history with Prometheus

Instance administrators can follow host CPU and memory usage, primary and commit
pool utilization, HTTP requests and 5xx responses per second, p95 request
latency, p95 database pool wait and failed webhook attempts per second. Liberty exports
measurements over OTLP/HTTP. The Console backend reads the history from Prometheus.
Host and pool percentages show the busiest sampled replica in each interval.
The live snapshot describes the Console process, which may run on another host.
Keep both endpoints private. Only the backend needs query credentials.

## Project usage

Project administrators can open **Usage** to compare request rates, server
errors, p95 latency, outgoing API bandwidth and query evaluation work
with the preceding window. Bandwidth counts response body bytes handed to
the HTTP transport. It excludes headers, transport overhead and requests
served by a downstream cache. Use CDN logs for edge traffic.

Configure the API and Console once per installation. Existing and new
projects share this setup. No per-project switch is required. Collection
starts with attributable traffic and cannot backfill earlier requests.
Current resource counts and document revisions work without Prometheus.

The CSV retains UTC sample times and leaves gaps blank. To compare two
30-day windows, keep at least 60 days plus the rate lookback in the backend.

Keep the tenant labels from the [instrument catalog](../README.md#metrics).
Each API job must identify one installation. Sharing a job name between
installations with overlapping project IDs can mix their series. Use a
separate metrics backend or isolate jobs and credentials per installation.
Traffic before tenant admission, overflow and missing samples can make
the series incomplete. Use the audit log for administrative changes.

## One host

Run the following from the repository root on the same host as the Liberty processes.
The [standalone Compose project](metrics.yaml) runs a single Prometheus server. It publishes
its unauthenticated API on IPv4 loopback only. Anyone on the host with access to that port
can read and submit measurements. Use this example on a trusted host.

```sh
docker compose -f deploy/compose/metrics.yaml up -d
curl -fsS http://127.0.0.1:19090/-/ready
```

Set these variables in the corresponding service environments and restart those processes
with their usual flags.

```sh
# On every liberty serve process
export OTEL_EXPORTER_OTLP_METRICS_ENDPOINT=http://127.0.0.1:19090/api/v1/otlp/v1/metrics

# On the liberty console process
export LIBERTY_METRICS_QUERY_URL=http://127.0.0.1:19090
```

Liberty uses the per-signal URL verbatim. Leave the general OTLP endpoint unset for
metrics alone. If you already export traces or logs, remember that Liberty sends
`OTEL_EXPORTER_OTLP_HEADERS` to **every** signal endpoint. Route the signals through a
trusted gateway when credentials must stay separate.

Send a few normal API requests, then allow at least two export intervals for rates.
Check that the job has active series over the past five minutes.

```sh
now=$(date +%s)
curl -fsSG http://127.0.0.1:19090/api/v1/query_range \
  --data-urlencode 'query=count({job="liberty"})' \
  --data "start=$((now-300))&end=$now&step=60"
```

An empty `result` means no series matched. Check the exporter logs and the job label.
A new installation has no past data to backfill. Failure series may first appear after
a failure. Look for actual request traffic when checking request latency.

[Prometheus configuration](prometheus.yml) sets 62 days of retention in the
`metrics-data` volume. Monitor free space as traffic and series counts change.
Stop with `docker compose -f deploy/compose/metrics.yaml down` to keep that volume
for the next start.

## Existing backend or containerized services

Each container has its own loopback address. For separate service containers or hosts,
use a private HTTPS endpoint reachable from the relevant process. Keep the ingestion
and query credentials separate.

- **Export.** Keep an existing OTLP/HTTP pipeline that feeds Prometheus or set
  `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT` to its full metrics URL. For direct Prometheus
  ingestion, enable the [OTLP receiver](https://prometheus.io/docs/guides/opentelemetry/)
  and use the path shown above. Preserve the standard `UnderscoreEscapingWithSuffixes`
  translation, histogram buckets and the `instance` label for each process.
- **Read.** Set `LIBERTY_METRICS_QUERY_URL` to the Prometheus-compatible base URL.
  The backend appends [`/api/v1/query_range`](https://prometheus.io/docs/prometheus/latest/querying/api/#range-queries).
  HTTPS is required off loopback. If authentication is required, inject a read-only
  bearer token via `LIBERTY_METRICS_QUERY_TOKEN` from your secret manager. Supply
  just the token value. Never put it in a URL or the browser environment.
- **Scope.** Set `LIBERTY_METRICS_JOB` to the stored `job` label. It defaults to
  the Console process’s `OTEL_SERVICE_NAME` (normally `liberty`). Use a distinct job per
  deployment and preserve it across replicas. For shared infrastructure, enforce
  tenant isolation at the backend or gateway. A job selector is only a filter.
