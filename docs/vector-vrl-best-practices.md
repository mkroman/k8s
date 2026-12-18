# Vector and VRL best practices knowledge base

This guide distills official Vector/VRL documentation, production write-ups,
success stories, and upstream optimization work into practical guidance for
maintainable, performant pipelines. It is a reference for changes in this
repository, not a replacement for the [Vector docs](https://vector.dev/docs/)
or testing against the pinned version.

Research snapshot: December 2026, focused on Vector 0.6x and VRL 0.4x. Vector
is pre-1.0 and upstream performance work lands frequently. Benchmark numbers
below are version- and workload-specific; production figures reported by
teams are marked as self-reported. Measure on the version you deploy.

## Core lessons

- **Clarity first, then measure.** VRL is an expression-oriented DSL; the best
  program most clearly expresses its output. Upstream keeps making ordinary
  clear VRL faster, so obscure micro-tricks age badly.
- **Filter and route before expensive work.** Drop infrastructure noise,
  disabled namespaces, and irrelevant signals before JSON parsing, regex
  matching, enrichment, or redaction.
- **Never put per-event I/O or environment lookups on the hot path.** Cache
  constants at config load or in enrichment tables, and gate expensive
  transforms so they only see events that need them.
- **Separate collecting from processing and durability.** Keep agents simple;
  put parsing, routing, batching, buffering, and heavy transforms in
  aggregators where they can be changed without a fleet-wide rollout.
- **Make failures explicit and testable.** Decide among drop, reroute, dead
  letter, or pass-through for every transform, and test all branches.
- **Test refactors differentially.** Capture old outputs over a broad fixture
  corpus, run the refactored VRL over the same events, and inspect every
  difference.
- **Treat Vector/VRL versions as part of the design.** Read release notes and
  upgrade guides, use `vector validate`, and re-measure after major upgrades.

## Production stories and field reports

### Architecture, migrations, and operating experience

| Source | What they did | Lesson that generalizes |
| --- | --- | --- |
| [Zerodha: Logging at Zerodha](https://zerodha.tech/blog/logging-at-zerodha/) (2023) | Replaced Filebeat and Logstash with Vector agents and a Vector aggregator cluster feeding ClickHouse. Agents parsed JSON/logfmt and enriched host/AWS metadata; aggregators buffered and batched inserts and routed by service. | Direct agent-to-ClickHouse inserts created too many parts/INSERTs during peaks and made tables read-only until compaction caught up; an aggregator turned writes into a predictable, durable batch strategy. They used `vector vrl` while developing transforms and `vector top` while operating. The migration also cut stored bytes substantially through a purpose-built schema (self-reported). |
| [Licious: Beyond the Log Line](https://www.licious.in/tech-blog/beyond-the-log-line-moving-licious-to-vector-and-victorialogs) (Dec 2026) | ~5 billion log lines/day; Vector agents collected Kubernetes logs, Vector aggregators parsed application JSON, stripped repeated Kubernetes metadata, capped oversized fields, and dual-wrote to VictoriaLogs and S3. | Stored rows shrank from 3,667 to 1,333 bytes (2.75x) after removing repeated metadata and capping fields, and oversized-field caps eliminated rejected bulk requests. Important cautions: a pod-local disk buffer can lose queued events when the pod is replaced, a finite buffer only buys time, an oversized record can trigger an HTTP 400 that loses a whole shared batch, and agents can reconnect unevenly after aggregator restarts. Watch *how many nodes are delivering*, not just total volume, and verify rendered configs rather than only values files. |
| [Maksim Nabokikh / Palark: Collecting logs in Kubernetes with Vector](https://palark.com/blog/vector-log-collection-kubernetes/) and [OSMC talk summary](https://blog.netways.de/blog/2024/06/14/osmc-2023-making-your-kubernetes-based-log-collection-reliable-durable-with-vector/) (2023) | Used Vector in hundreds of Kubernetes clusters with a reloader that validates/generates config, RBAC-protected metrics, read-only `/var/log`, and 120s termination grace. | Three real outages are worth repeating: (1) sink backpressure + kubelet rotation left Vector holding deleted log files open until the node disk filled, so let logs leave the node and tune buffers; (2) a per-file metric label exploded Prometheus cardinality and Vector memory, and global metric expiry fixed memory but created gaps that broke PromQL `rate()`; (3) simultaneous agent restarts sent pod `LIST` requests that overwhelmed etcd/apiserver, fixed with `use_apiserver_cache = true` and Kubernetes Priority & Fairness limits. |
| [Shivam Kumar: Logs as a Pipeline, Not a Pile](https://www.kshivam.com/blog/vector-kubernetes-logging-pipeline) (2023) | DaemonSet agents forwarded untouched Kubernetes logs through Kafka to StatefulSet aggregators writing S3 with dead-letter and fallback routes. | "Dumb agents, smart aggregators" reduced per-node CPU and fleet-wide rollout risk. `reroute_dropped` only does something when paired with `drop_on_error` (or `drop_on_abort`); `.dropped` carries the original event plus `metadata.dropped.reason/message` and is replayable. `[[tests]]`, `no_outputs_from`, `extract_from` named outputs, `vector test` (non-zero exit on failure), and `vector tap --outputs-of ...` make branches verifiable. |
| [Chick-fil-A: Observability at the Edge](https://medium.com/chick-fil-atech/observability-at-the-edge-b2385065ab6e) (2023) | Observability for ~2,800 edge Kubernetes clusters with constrained bandwidth. Edge Vector keeps rolling local storage offline, filters to ERROR by default, and accepts a cloud API request to temporarily raise a specific pod to DEBUG (usually 30 minutes, auto-reverted). A central Cloud Vector fans out to each team's backend. | Logging must never starve business traffic: separate bandwidth/VLANs, bound local retention, filter the default stream, make temporary debug opt-in and self-expiring, and keep log fan-out centralized. Avoid direct app/IoT-to-cloud bypasses of bandwidth controls. |
| [HashiCorp: HCP Vault observability at scale](https://www.hashicorp.com/en/blog/hcp-vault-observability-at-scale-using-datadog-s-vector) (2022) | Managed Vault service needed to export metrics and audit logs to customers' Datadog, Grafana, or Splunk tenants with network-partition tolerance, audit-log rotation handling, and low compute cost. They chose Vector + VRL and generated sink-specific config programmatically in CI/CD. | A single vendor-agnostic pipeline reduced integration work; config generation kept per-tenant sink wiring immutable and testable. They reported <2% CPU for their use case and contributed cgroup metric support upstream. |
| [Railway: Rebuilding log storage and search](https://blog.railway.com/p/building-logs-v2) (2022) | Docker syslog → local Vector agent → external central Vector → filesystem for real-time tailing plus batched Google Cloud Storage for history. Internal metrics went through Vector's Datadog sink with dashboards/alerts. | A thin local collector plus a central batching/storage service split streaming latency from durable query storage. Pipeline self-monitoring was part of the launch, not an afterthought. |
| [Coc Coc: Quick words on Vector](https://medium.com/coccoc-engineering-blog/quick-words-on-vector-c18eb3ed4633) (2021) | Replaced PHP workers connecting directly to Kafka (one message per connection, blocking request workers) with a loopback syslog sidecar running Vector, VRL JSON parsing, and batched compressed Kafka writes. | Batching and compression fixed application latency and broker efficiency; a couple of Vector pods handled volume that previously overwhelmed eight Logstash instances (self-reported). They highlighted VRL's compile-time checks, explicit fallible handling, unit tests, and secondary pipeline for failed events; note this predates many current VRL improvements. |
| [Vladimir Dubov: Cutting cloud costs with Vector](https://vdubov.dev/posts/fluentd-to-vector/) (2025) | Phased Fluentd → Vector migration: Vector aggregator first, then agents alongside Fluentd, migrating services/connectors one at a time with a failover index and old/new log comparison. | Phased migration avoids a big-bang cutover. Template/legacy protocol differences (Logstash TCP, HTTP JSON, Fluent/Filebeat inputs) and routing logic were the hard part, not raw forwarding. Self-reported result: fewer/smaller instances and much lower EC2 spend. |
| [Quickwit: Binance story](https://quickwit.io/blog/quickwit-binance-story) | Migrated petabyte Elasticsearch clusters; initially used ~600 Vector pods at ~21M log lines/s, later moved transformations into Quickwit's native VRL support. | Vector scales to huge pipelines, but keep transformations in the layer that is cheapest to scale and operate; re-evaluate placement as the backend gains native VRL. |
| [Quickwit: Kalvad case study](https://quickwit.io/stories/kalvad-migration) | Vector + Quickwit on object storage, growing from 2 TB to 100 TB logs with roughly 10x TCO reduction. | Object-storage-backed search plus a configurable pipeline can be cost-effective; Vector integrates cleanly with OTLP and HTTP JSON ingest. |

The recurring architecture is **simple agents → durable/pull-based transport
when needed → aggregators for transformation, batching, routing, and durable
sinks**. Complexity belongs in a tier that can be scaled and rolled out without
touching every node. Edge deployments add a second constraint: filter and
buffer locally so logging cannot compromise the primary workload.

### Production users: self-reported patterns

From the [Vector production-users thread](https://github.com/vectordotdev/vector/issues/790)
(comments span 2019–2026; treat figures as self-reported and some setups predate
current releases):

- **Atlassian**: edge telemetry around 16 TB/day and billions of events/hour;
  chose Vector over Fluentd for lower resource use, unit-testable config, and
  VRL replacing Lua/WASM transformations.
- **FanDuel**: ~1M events/sec intake through an NLB/VPC endpoint; uses Vector
  for Route53 enrichment, audit-log intake via sidecar HTTP listener, network
  device syslog preprocessing, and Kubernetes agent log/metric/trace tagging
  and filtering.
- **Quad9**: DNS telemetry across >260 locations, hundreds of billions/day and
  targeting >1T/day; aggregates and strips personal data at the edge, emits
  Prometheus metrics, uses enrichment and `dnstap`/protobuf sources, and is
  the primary Kafka I/O tool. Reported replacing 6+ years of custom Go in
  about two months.
- **RELEX**: central log pipeline/router with nearly 100 transforms/routes at
  up to ~100K logs/sec peak; replaced Fluentd on the same hosting spec for
  better performance and functions. Called out unit testing, input/output
  support, monitorability, config/env templating, per-environment validation,
  and memory enrichment tables as reasons they kept expanding it.
- **Riot Games**: company-wide telemetry pipeline to Datadog, valuing
  built-in pipeline self-monitoring and `vector tap`.
- **Comcast**: one team reported ~8 TB/day to Elasticsearch; **Zerodha**,
  **Timescale**, **Wiremind**, **Scaleway**, and **Deckhouse/Flant** also
  report production use at fleet or multi-cluster scale.

### Counterpoints, benchmarks, and caveats

- **Benchmark methodology matters.** The vendor-run
  [VictoriaMetrics log-collector benchmark](https://victoriametrics.com/blog/log-collectors-benchmark-2026/)
  (March 2026) tested Vector 0.53.0 with an official chart, default config,
  1 CPU / 1 GiB limit, and a single kind node. It self-reports 25K logs/sec
  peak for Vector and 0.412 CPU / 153.5 MiB at 10K logs/sec, with the vendor's
  own vlagent leading. VictoriaMetrics has a commercial interest, the version
  is older than current 0.64, and default configuration is not tuned—so use
  it as a failure-mode checklist, not a universal ranking. Useful findings:
  - Vector 0.53 produced occasional malformed/split records during containerd
    log rotation (reported upstream as
    [vector#24981](https://github.com/vectordotdev/vector/issues/24981)).
  - Default `kubernetes_logs.glob_minimum_cooldown_ms` was 60s, which missed
    some logs written to new pod files before they disappeared; the benchmark
    lowered it to 10s. Check the default in the pinned version and test
    short-lived pods.
  - Under overload, open handles to rotated log files accumulated (default
    `rotate_wait_secs` is unlimited), risking node disk exhaustion; lowering
    it trades disk safety for potential loss of unread rotated data.
  - Pod metadata could be lost when a pod was deleted while Vector still had a
    backlog of its logs.
- **Old experience reports are version-specific.** [Sean K. Liao's 2022
  report](https://seankhliao.com/blog/12022-12-29-vector.dev-experience-report/)
  praised `vector tap` and unit tests as a safety net for big refactors, but
  hit flat event namespacing, pre-1.0 breaking patch releases, verbose VRL
  fallibility, hard-to-reuse config graph structure, and resource leaks.
  Several of those areas (namespacing, compiler/reload performance, metrics
  expiration) have changed since; the lessons about explicit schema
  namespacing, pinning/upgrading deliberately, and CI validation still hold.
- **Practitioner filter-ordering report.** A small-cluster
  [Kubernetes logging write-up](https://medium.com/@hakimnaufal/centralized-logging-in-kubernetes-with-vector-0324475e9b55)
  (March 2026) reports dropping ~95% of logs in its first two coarse filters
  and switching from a container-name allowlist to a namespace allowlist plus
  per-pod opt-out label to avoid editing VRL on every new service. It also
  admitted skipping `vector validate` until errors appeared at pod startup—a
  practice to avoid, not copy. Treat the percentages as self-reported and
  unbenchmarked.
- **Schema parity matters during agent replacement.** [Mahmood Rahimi's 2026
  Datadog-agent → Vector post](https://medium.com/@mahmood1/replacing-datadog-agents-with-vector-and-saving-4f231cd8379e)
  lost expected tags on the first cutover and needed VRL work to recreate
  Datadog tag fields. Inventory required fields/tags before cutover, compare
  old/new events, and use the VRL Playground or `vector vrl` for fast
  iteration. It also uses per-event `get_env_var(...)`, which the next section
  shows is a CPU trap at scale.

## VRL optimization and refactoring stories

### What operators changed, and what it bought them

- **Move constants out of per-event execution.** In
  [vrl#914](https://github.com/vectordotdev/vrl/issues/914) (Vector 0.37.0), a
  metrics pipeline called `get_env_var()` three times for every metric to add
  feature-flag tags. CPU spiked as more env checks were added. Restricting the
  transform to only the ~30% of metrics that needed it saved roughly 2–3
  Kubernetes vCPUs (from ~10 to ~7–8). Upstream noted that environment
  variables can be templated into config at load time, and the caching request
  remained open when checked. Lesson: do not read env, DNS, files, or HTTP per
  event; template constants at config load, use memory enrichment tables for
  lookup data, and route/gate events before expensive transforms.
- **Put coarse, cheap filters first.** The practitioner report above put
  namespace/infrastructure exclusion before JSON parsing and per-service
  rules, so the expensive stages only ran on the surviving 5%. The exact
  percentages are unverified, but the principle matches upstream thread
  engineering and production experience: move selection as early as possible,
  and keep allowlists at namespace/label level so new services do not require
  VRL edits.
- **Cache compile results for very large configs.** In
  [vector#20555](https://github.com/vectordotdev/vector/pull/20555), a user
  with ~2,000-line VRL configurations showed each remap compiling VRL up to
  eight times during graph construction. Caching compile results cut config
  test/load times from 11.40s → 4.79s (single), 67.18s → 28.60s (six files),
  and 120.38s → 32.39s (chained). Vector 0.63 later removed output-port
  compiles and shared compiled programs across concurrent batches. Lesson:
  giant VRL programs have compile/reload cost on older versions, but before
  splitting configs purely for compile speed, upgrade; split for
  clarity/testability, not folklore.
- **Generate configs instead of hand-copying variants.** HashiCorp's HCP Vault
  team generated sink-specific Vector configuration (including VRL transforms)
  and rolled it out immutably through CI/CD, rather than maintaining one
  hand-edited pipeline per destination/tenant. Lesson: templating/config
  generation makes per-sink schemas auditable and testable; generated output
  still needs validation and review.
- **Route failures; do not poison or discard them.** Coc Coc used a secondary
  pipeline for failed events, and Shivam Kumar's Kubernetes pipeline combined
  `drop_on_error: true` with `reroute_dropped: true` and an S3 dead-letter
  sink. Unit tests exercised the `.dropped` output and dead-letter metadata.
  Lesson: `drop_on_error` alone changes failure handling only; pairing with
  rerouting preserves the original event for replay. Design the dead-letter
  sink and alerting as part of the transform change.
- **Refactor with differential fixtures.** In this repository,
  `normalize_traefik_access` was rewritten for clarity/efficiency and checked
  by running old and new programs over 349 generated fixtures and comparing
  exact serialized output before accepting the change. Existing
  `hack/ci/test-vector-config.py` cases continue to run through `vector vrl`
  and check schema/redaction/edge cases. Lesson: differential testing catches
  subtle null/type/unit regressions that code review misses; keep the corpus
  and add a case whenever a bug or policy edge is found.

### Upstream VRL and Vector performance changes

These are upstream patches, not things to reimplement by hand. They show which
idioms are already optimized and why upgrading can be the highest-leverage
"refactor."

| Version / change | What changed | Reported result (upstream benchmarks) | Operator takeaway |
| --- | --- | --- | --- |
| VRL 0.34 ([vrl#1811](https://github.com/vectordotdev/vrl/pull/1811), [#1798](https://github.com/vectordotdev/vrl/pull/1798), [#1784](https://github.com/vectordotdev/vrl/pull/1784)) | Precompute `parse_regex`/`parse_regex_all` capture names and indices; improve `parse_regex_all` with literal patterns in concurrent workloads; speed up `truncate` with suffix. | Upstream parse-regex/capture benchmarks improved in cited cases; concurrent literal-regex workloads improved. | Prefer literal regexes and `parse_regex` over hand-rolled parsing; keep patterns static. |
| VRL 0.36 ([vrl#1953](https://github.com/vectordotdev/vrl/pull/1953), [#1932](https://github.com/vectordotdev/vrl/pull/1932)) | `merge()` zero-clone ownership, size-adaptive shallow merge, compile-time constant handling, heap-stack deep merge; `for_each` iterates collections directly and reuses slots. | `merge`: up to +120% throughput for large-into-small shallow merges, +26% for large flat objects, small ~53ns trade-off for deep-merge stack safety. `for_each`: 23–41% throughput improvement for arrays/objects. | Readable built-ins (`merge`, `for_each`) are fast and keep getting faster; still avoid merging huge objects when a fresh bounded output object is simpler. |
| VRL 0.37 ([vrl#1984](https://github.com/vectordotdev/vrl/pull/1984), [#1987](https://github.com/vectordotdev/vrl/pull/1987)) | Variable subpath reads clone only the selected leaf; event/metadata query paths are compiled once and cached. | Subpath-heavy benchmark (20-field object, 5 reads) −62.4% time; parse JSON + remap 6 fields −52.9%; field reads −25–34%; eight-field remap −25.2% in local Criterion runs. | Read scalar paths directly instead of copying whole `.attributes`/payload objects into locals. Upgrade to benefit from compiler caching. |
| VRL 0.38 ([vrl#2002](https://github.com/vectordotdev/vrl/pull/2002)) | Unused assignment results (statement position in blocks) are moved instead of deep-cloned. | ~6.6% throughput improvement in Vector's `datadog_agent_remap_blackhole` regression case. | Assigning a fresh `out = {...}` and then `. = out` is the intended idiom and benefits automatically. |
| VRL 0.40–0.41 ([VRL changelog](https://github.com/vectordotdev/vrl/blob/main/CHANGELOG.md)) | More precise target queries, fewer path-formatting regexes, faster timestamp rendering, `unnest` clone avoidance, and other stdlib allocation reductions. | Qualitative/reported improvements; some remove regex cache contention across threads. | Keep programs simple; upgrade for standard-library gains rather than duplicating them in VRL. |
| Vector 0.63 ([vector#27200](https://github.com/vectordotdev/vector/pull/27200), [#27300](https://github.com/vectordotdev/vector/pull/27300)) | Don't compile every remap just to list output ports; share transform/VRL definitions across concurrent batches while keeping mutable state per worker. | In a benchmark where each event ran only a small part of a large VRL program, throughput reached 3.1x at default chunk size (1,000 events) and ~33x at chunk size 8. | Large branchy remap programs benefit from 0.63+. `--chunk-size-events` (`VECTOR_CHUNK_SIZE_EVENTS`) defaults to 1,000; benchmark before reducing it because it affects batching/latency/memory. |
| Vector 0.64 ([release notes](https://vector.dev/releases/0.64.0/)) | JSON decoder writes directly into Vector values (~40% faster decoding in benchmarks); disk-buffer reader stall fixed; internal-metrics expiration leak fixed; better shutdown flush for partial batches; OTel sink deprecations. | Upstream benchmark/release results; not a blanket pipeline speedup. | Upgrade fixes real stalls/leaks; check breaking changes and deprecations before every upgrade. |

Additional upstream findings worth knowing:

- **Dynamic regexes compile every call.** VRL's own function notice now states
  that non-literal regex patterns are compiled on every call, while literals
  compile once at program compile time. Earlier PRs
  [#15079](https://github.com/vectordotdev/vector/pull/15079) (regex `Arc`)
  and [#10202](https://github.com/vectordotdev/vector/pull/10202) (precompile
  `parse_groks` lookup paths) show regex/capture work can dominate profiles.
  Keep regexes literal; prefer purpose-built parsers (`parse_json`,
  `parse_syslog`, `parse_nginx_log`, `parse_key_value`, etc.) and string
  primitives.
- **Regex JIT is an active upstream experiment, not a stock option.** A
  production contributor's optional PCRE2 JIT + shared-capture work
  ([vrl#2050](https://github.com/vectordotdev/vrl/pull/2050),
  [vector#27227](https://github.com/vectordotdev/vector/pull/27227), Nov 2026)
  measured logging CPU dropping from 5.300 to 4.951 cores (6.6%) in one
  50K-events/s end-to-end benchmark. The same user's broader upstream patch
  stack ([vector#27121](https://github.com/vectordotdev/vector/issues/27121))
  reports 3.5–4.5K → 7.5–8K log/sec/core on a VRL+regex→Loki path and further
  syslog gains. These PRs are open/draft, require custom builds, and review
  found regex-engine semantic differences (nullable repetitions, byte-set
  matching, options on imported regexes). Do not depend on them; the default
  Rust regex backend remains the safe supported choice.
- **A misdiagnosed `del()` slowdown.** [vector#12634](https://github.com/vectordotdev/vector/issues/12634)
  reported a 3x throughput drop after adding ten `del()` calls to a remap
  transform. The reporter later found the real cause was OpenSearch ingest
  pressure from new fields—Vector was merely throttling. Lesson: profile the
  whole path and check destination backpressure before rewriting VRL.
- **Old VRL regex regressions are historical, not current truth.**
  [vector#9967](https://github.com/vectordotdev/vector/issues/9967)
  (2021) and [#14898](https://github.com/vectordotdev/vector/issues/14898)
  (2022) documented severe regex/template contention in old versions and
  missing capture optimizations. Many later PRs fixed these. Always qualify
  performance anecdotes with the Vector/VRL version.
- **Function-composition design is deliberate.** The
  [VRL design principles](https://github.com/vectordotdev/vrl/blob/main/DESIGN.md)
  state that VRL avoids user-defined functions/modules/classes to keep
  programs readable top-to-bottom, prioritizes clarity over mutation tricks,
  keeps programs stateless per event, and warns that network-dependent VRL
  functions live outside its performance envelope.

### Refactoring and optimization playbook

1. **Baseline the behavior and the cost.**
   - Capture representative events into a fixture corpus (normal, missing
     fields, nulls, wrong types, protocol/IP edge cases, adversarial
     redaction inputs).
   - Record old outputs and, if performance is the goal, measure the actual
     component on the production Vector version with production-like load.
   - Check destination health/backpressure too; Vector slowdowns can be
     upstream of the destination rather than in VRL.
2. **Refactor for shape and dataflow.**
   - Replace the entire event with a fresh bounded object (`. = out`), or
     delete unused high-volume fields before storage. Do not carry raw
     envelopes or megabytes of metadata downstream.
   - Parse each input once; derive multiple fields from the parsed local.
   - Read scalar subpaths directly; don't assign huge nested objects to locals
     just to read several fields.
   - Prefer built-in parsers and string/IP/collection functions over regex
     chains; use regex literals for fixed patterns.
   - Cache constants at config load (environment templating) or enrichment
     tables; never call `get_env_var`, `dns_lookup`, or HTTP per event.
   - Keep fallibility explicit; choose `??`, `(value, err)`, or `!`/`abort`
     intentionally. Prefer early `abort` checks for required fields so the
     rest of the program is infallible and simpler to type-check.
3. **Test as code.**
   - Run old vs. new programs over the fixture corpus (differential test) and
     diff exact results; explain every intended difference.
   - Use Vector's `[[tests]]` framework to test named outputs and branches
     (`extract_from`, `.dropped`, `no_outputs_from`), plus fixture tests for
     VRL programs and schema compatibility.
   - Run `vector validate --no-environment` (and `--deny-warnings` where
     practical) and `vector test` in CI. Render Helm/Kustomize values before
     validating; test each environment overlay.
4. **Measure the refactor.**
   - Enable `measure_cpu_usage: true` on the specific remap transforms/sinks
     to emit `component_cpu_usage_ns_total` (0.63+; it adds a
     `clock_gettime` call per poll, so use selectively), or use `vector top`,
     component metrics, `vector tap`, and temporary
     `--allocation-tracing` (Unix; `component_allocated_bytes` and related
     metrics; previously observed ~20% throughput overhead, so debugging
     only).
   - Compare throughput, CPU, memory, discarded events, and latency on the
     same release and workload before/after.
5. **Roll out with an exit path.**
   - Keep a differential/fixture suite in CI, roll out in stages, watch errors
     and discard metrics, and keep the previous config easy to restore.

### Optimization anti-patterns to avoid

- **Don't over-fit to old microbenchmarks.** Upstream removes deep copies,
  caches path lookups, optimizes stdlib functions, and changes regex
  internals. Re-benchmark on the pinned version; clear code often becomes
  faster after an upgrade for free.
- **Don't optimize only isolated VRL.** A program microbenchmark excludes
  source decoding, transform concurrency, serialization, sink batching, and
  network/backpressure. End-to-end benchmarks can move for reasons unrelated
  to VRL.
- **Don't turn every transform into its own stage or one giant program by
  default.** Splitting by responsibility can reduce per-event work (gate
  expensive branches with cheap filters) and improve testability; on 0.63+,
  compile/reload and concurrent reuse are much less of an argument for
  monoliths, but too many tiny stages still add queueing/config complexity.
- **Don't sacrifice schema correctness for speed.** Dropping required-field
  validation or silently coercing nulls to zero/empty can create
  valid-looking bad data. Keep validation, explicit drop/reroute policy, and
  bounded inputs.
- **Don't ignore the human loop.** Give components meaningful stable IDs,
  comment "why" (units, redaction policy, protocol quirks), and keep one
  source of truth for schema. Use `vector vrl`/Playground for small checks
  and `vector tap` on named outputs when behavior spans topology.

## Maintainable VRL

### Write the output, not a procedure

VRL is an expression-oriented DSL, not a general-purpose programming language.
Its design guide says: *"The best VRL program is the one that most clearly
expresses its output."* [VRL design principles](https://github.com/vectordotdev/vrl/blob/main/DESIGN.md)

- **Declare the final shape once** with an object literal or a short sequence
  of field assignments. Replacing a noisy incoming event with a fresh object
  also prevents accidental envelope leakage.
- **Delete unused fields early** if keeping the original event; dropping
  repeated metadata and oversized payloads reduces storage/bandwidth (see
  Licious and Zerodha). Don't confuse downstream storage savings with local
  CPU—`del()` itself is not inherently slow (the old `del` slowdown report
  was OpenSearch backpressure).
- **Prefer flat, predictable output** with unit suffixes
  (`duration_seconds`, `size_bytes`) and stable names. Stable schemas make
  downstream mappings and tests possible.
- **Use local variables for reused values**, not for the whole input map.
  Read scalar subpaths directly; avoid copying large `.attributes` or payload
  objects.
- **Keep comments for "why"**, especially for protocol quirks, null coercion,
  redaction policy, truncation limits, and metric/unit conventions.
- Remember VRL programs are stateless per event. Use transforms such as
  `reduce`/`aggregate` when state across events is required, and use
  enrichment tables for shared lookup data instead of hidden per-event I/O.

### Types, nulls, and errors

VRL compiles with progressive type checking and fail-safety checks. Unhandled
fallible calls do not compile. [VRL reference](https://vector.dev/docs/reference/vrl/) ·
[VRL errors](https://vector.dev/docs/reference/vrl/errors/)

- **Coerce deliberately.** `to_int(null)` and `to_string(null)` coerce null to
  `0`/`""` rather than erroring. Check for missing/null required fields before
  conversion when zero/empty would be misleading.
- **Assignment errors return empty values.** `value, err = fallible()` sets
  `value` to the type's empty value (`0`, `""`, `{}`, `[]`, epoch timestamp,
  `null`, etc.) when it fails. Always check `err == null` before using `value`;
  otherwise a failed conversion looks like valid zero/empty data.
- **Use fallibility as documentation.**
  - `??` (coalesce) for optional values with a safe default or fallback parser
    chain.
  - `if err != null` / `(value, err)` when different failure handling matters.
  - `!` only when an error should abort/drop the event and the transform is
    explicitly configured for that outcome (`drop_on_error` / dead letters).
- **Distinguish `exists()` from non-null checks.** A present key can still be
  null; choose the check that matches the contract and test both cases.
- **Do not silently coerce schema drift into valid-looking defaults.** A
  missing HTTP status becoming `0` hides breakage; aborting or routing to a
  dead-letter path makes it observable.
- **Make drop behavior explicit.** For `remap`:
  - `drop_on_error` defaults `false`: on a VRL runtime error the *original*
    event is forwarded unchanged unless set `true`.
  - `drop_on_abort` defaults `true`: `abort` drops the event unless set
    `false`, in which case the original unmodified event is forwarded.
  - `reroute_dropped: true` sends dropped/aborted events to the `.dropped`
    output with original fields plus `metadata.dropped` reason/message, and
    only has an effect when the corresponding `drop_on_*` option is enabled.
  - In Vector 0.64, runtime errors are logged and counted in
    `component_errors_total` unless routed to `.dropped`: `drop_on_error` /
    `reroute_dropped` combinations `false/false`, `false/true`, and `true/false`
    log/count errors; `true/true` routes to `.dropped` and does *not* log or
    count them in that counter, so monitor `.dropped` throughput separately.
- **Use `assert!` in tests.** Unit-test assertions should be infallible
  (`assert!`/`assert_eq!`) so failures abort the test clearly.

### Prefer built-in functions and literals

- Search the [VRL function reference](https://vector.dev/docs/reference/vrl/functions/)
  before writing a custom parser. Common observability parsers include
  `parse_json`, `parse_regex`, `parse_key_value`/`parse_logfmt`,
  `parse_url`, `parse_query_string`, `parse_timestamp`, `parse_syslog`,
  `parse_nginx_log`, IP helpers, and string/collection helpers.
- **Prefer structured parsers over a chain of regexes.** Use `split`,
  `decode_percent`, `strip_whitespace`, `map_values`, and normal string
  functions for query/URL/IP normalization. Use
  [`match_any`](https://vector.dev/docs/reference/vrl/functions/#match_any)
  when matching one field against multiple literals rather than a long
  `match(...) || match(...)` chain (see
  [vrl#110](https://github.com/vectordotdev/vrl/issues/110)).
- **Use regex literals (`r'...'`) for fixed patterns.** VRL's function
  reference notices that dynamic regex expressions are compiled on every
  call, while a literal is compiled once at program compile time. Regex
  cloning, capture allocation, and regex pool/cache contention have all been
  measurable upstream—prefer parsers and literals.
- **Parse once.** Avoid repeatedly parsing the same message/JSON inside
  multiple branches; assign the parsed value once and derive fields from it.
- **Do not parse fields you never use.** Parsing User-Agent into browser/OS
  objects has ongoing maintenance and schema cost; store the original string
  unless analytics require derived fields.
- **Prefer composition over tricks.** Design guidance explicitly warns against
  micro-optimizations that make the transformation less clear. Avoid
  per-event network functions: the design guide says network-dependent VRL
  operations are outside its predictable performance envelope, and the function
  notices warn they are synchronous blocking calls. Cache external data in
  enrichment tables instead.

### Idempotence, privacy, and bounded input

- **Allowlist source fields** when the producer supports it (for example
  Traefik access-log fields). Never rely on a destination to discard secrets.
- **Redact by normalized key**, not only exact raw text. Case variants,
  percent-encoding, bracket suffixes, duplicate parameters, and alternative
  separators are common bypasses. Redaction is a deny-list, not proof of
  anonymity; document the list and add a test for every new credential scheme.
- **Bound untrusted strings** (paths, queries, User-Agent, headers) and sink
  batch sizes. This limits storage amplification, prevents oversized records
  from breaking shared batches (Licious reported HTTP 400 losing whole
  batches), and keeps disk buffers usable during pathological traffic.
- **Make transforms idempotent** where practical so replaying buffered or
  dead-lettered events produces the same document.
- **Be cautious with parsing arbitrary nested JSON.** Extremely deep/nested
  JSON from untrusted users can create storage/indexing pressure downstream;
  bound or flatten fields you actually need instead of keeping arbitrary parsed
  blobs.

### Test VRL like code

- Use Vector's [unit test framework](https://vector.dev/docs/reference/configuration/unit-tests/)
  (`[[tests]]`, `insert_at`, `extract_from`, `no_outputs_from`, VRL
  `assert!`/`assert_eq!`) to test transforms, routing, filtering, and dropped
  outputs through the actual topology. Tests can insert at a transform, test
  multiple chained transforms, use named outputs, and assert no output.
- Use the `vector vrl` CLI or the [VRL playground](https://playground.vrl.dev)
  while developing. Repository CI can also run fixture events through
  `vector vrl` and compare output against the destination schema.
- Cover:
  - canonical input and exact output shape;
  - missing, null, wrong-type, and empty values for required and optional
    fields;
  - protocol/method edge cases and IPv4/IPv6 forms;
  - redaction adversarial cases, asserting the secret does not appear anywhere
    in serialized output;
  - error/abort paths and dead-letter routing;
  - the contract between emitted fields and the destination mapping.
- For a refactor, run a **differential test** over generated fixtures comparing
  old and new output. This catches unintended behavior changes better than
  reading the program alone.
- Make `vector test` and `vector validate --no-environment` blocking CI checks.
  `vector validate` catches schema, type, ignored-field, and topology errors
  before startup (exit code 78 on failure); `--deny-warnings` turns probable
  mistakes/deprecations into failures. `vector test` exits non-zero on failure
  (e.g., 78), so CI blocks regressions.

### Performance rules of thumb

- Read direct scalar subpaths rather than cloning entire objects; newer VRL
  releases specifically optimize variable subpath reads and cached event path
  lookups—keep programs scalar-oriented to benefit.
- Avoid duplicate conversions/parses and repeated regex work. Bind reused
  results to locals; parse once; use safe fallback parsers with `??`.
- Keep transforms small and composable; use routing/filtering to avoid running
  expensive parsing on events that do not need it. In high-volume pipelines,
  filtering/sampling before parsing saves CPU for every later stage.
- Avoid `get_env_var()` per event (see vrl#914); template constants into config
  or use enrichment tables. Avoid synchronous network functions in remap.
- Do not hand-optimize around deep clones or function calls that recent VRL
  compilers now eliminate; upgrade first. Benchmark on your workload and
  pinned version.
- Use `measure_cpu_usage`, `vector top`, internal component metrics,
  `vector tap`, and profiling to find hot components before changing clear
  code. VRL design guidance prioritizes clarity because VRL compiles to native
  code and optimizations should not depend on obscure tricks.

## Vector configuration best practices

### Architecture and responsibility boundaries

- **Use the best tool per role.** Vector should replace generic forwarding
  agents, but integrate with vendor-specific agents when they produce data
  Vector cannot. [Architecting guide](https://vector.dev/docs/setup/going-to-prod/architecting/)
- **Simple agents, capable aggregators.** Agents collect and forward; put
  parsing, enrichment, routing, and heavy transforms in aggregators so changes
  do not roll out to every node. Note that Zerodha's agents still did
  parse/enrich and its aggregator focused on batching/routing—choose the split
  by CPU/fleet rollout/backpressure needs, not dogma.
- **Deploy close to the data and within network boundaries.** Avoid a single
  monolith aggregator. For HA, distribute across nodes/AZs, keep any node below
  roughly 33% of total volume (Datadog's guide says ≤50% when vertically
  scaling, with at least two instances), and front push-based aggregators with
  a Layer 4 load balancer that balances connections and supports HTTP/gRPC and
  acknowledgements. [High availability](https://vector.dev/docs/setup/going-to-prod/high-availability/) ·
  [Sizing](https://vector.dev/docs/setup/going-to-prod/sizing/) ·
  [Datadog scaling best practices](https://docs.datadoghq.com/observability_pipelines/scaling_and_performance/best_practices_for_scaling_observability_pipelines/)
- **Use pull-based durable transport when agents cannot be blocked.** Kafka
  turns aggregator outages into consumer lag rather than node backpressure and
  data loss; agents can keep shipping while aggregators catch up. Seek
  end-to-end acknowledge/load-balance behavior for push sources; avoid
  client-side load balancing in favor of a real L4 LB/connection pooling when
  scaling push aggregators.
- **Use shared configuration, not shared fate.** A common configuration across
  instances gives consistent behavior; DNS/service discovery and load
  balancers provide HA. Use configuration templating (Helm values, generated
  YAML, Jsonnet, CUE) for fleets and keep generated configs reviewed and
  validated. [Pipeline model](https://vector.dev/docs/architecture/pipeline-model/)
- **Place edge controls deliberately.** For constrained/edge sites, filter
  default streams, bound local persistence, rate-limit/sampling as needed, and
  keep temporary debug controls self-expiring (Chick-fil-A). Logging must not
  starve the primary workload's bandwidth/disk/CPU.

### Pipeline design and routing

- **Separate systems of record from systems of analysis.**
  - System of record: aggregator role, disk buffer, end-to-end
    acknowledgements, larger batches (`max_bytes` ≥ 5 MiB), longer flush
    timeout (≥ 5 min), compression, archive raw/less-processed data for replay.
  - System of analysis: memory buffer, short flush timeout (≤ 5 s), remove
    unused fields, filter/sample as appropriate.
  - These are starting points: test against destination request limits and
    your backlog/RPO/RTO. Compression choices (gzip vs snappy/zstd) trade CPU
    and latency for bandwidth; measure (one practitioner reported ~70%
    bandwidth reduction for ~5% CPU increase with gzip).
- **Buffer per destination.** Sink-level buffers let each destination have its
  own policy and prevent one slow destination from immediately stalling every
  other route. Avoid sharing a blocking transform/source path between a
  critical branch and an unrelated high-volume branch.
- **Give every route a fallback.** Route on required labels/fields only after
  defining what happens when they are missing; otherwise templated sink keys
  can fail at render time and drop events.
- **Keep dropped events inspectable.** `drop_on_error` without a destination
  loses data; pair it with `reroute_dropped` or a dead-letter sink when events
  must be recoverable. The default remap behavior forwards the original event
  unchanged on error, which can poison a sink expecting the normalized schema.
  Make the choice explicit and alert on both error and discard counters; if
  using `.dropped` on 0.64+, remember routed errors are not counted in
  `component_errors_total`, so alert on the dead-letter path itself.
- **Fail closed or fail observable at the schema boundary.** Use strict
  destination mappings when the pipeline owns the schema, and monitor
  schema/parse errors; do not let an unprocessed envelope pass for a valid
  record. Guard against oversized records/fields before shared batches are
  rejected (Licious).
- **Filter early and cheaply.** Put coarse namespace/label/level filters before
  JSON parsing and heavy VRL. Route first, then run expensive transforms only
  on the subset that needs them.

### Buffers, acknowledgements, and retries

- **Memory buffers** are fastest but not durable; size is in event count, so
  memory varies with event size. **Disk buffers** are write-ahead logs with
  checksums, survive restarts, synchronize roughly every 500 ms, have a
  minimum usable size of about 256 MiB and a rigid maximum, and stop Vector on
  disk I/O/full-disk errors rather than silently corrupting data.
  [Buffering model](https://vector.dev/docs/architecture/buffering-model/)
- **Choose `when_full` by data value.** `block` is the default and provides
  backpressure and ordered delivery for durable data. `drop_newest` is only
  appropriate for low-value/duplicate data (and is warned against with memory
  buffers on bursty workloads). Overflow buffer topologies are not yet
  recommended for production and do not guarantee ordering.
- **Size disk buffers from throughput, not guesses.** Vector recommends sizing
  for roughly 10 minutes of data as a starting point, at ≥ 2× expected disk
  throughput. Ensure the volume containing `data_dir` has room for the sum of
  all disk buffers plus headroom. A disk I/O failure or full disk causes
  Vector to stop rather than corrupt buffered data.
- **Remember what a disk buffer does not protect.** It does not survive PVC
  deletion or pod-local storage loss (Licious lost queued events when pods
  were replaced), it does not help before events reach it (source buffers/file
  rotation), and it cannot guarantee delivery if downstream rejects a record
  or an oversized batch in a non-retryable way. A Kubernetes StatefulSet PVC
  improves restart durability but is still not a backup; plan storage class,
  free-space monitoring, and capacity separately from config changes.
- **Never mutate immutable Kubernetes StatefulSet storage templates in
  place.** Plan PVC capacity/migrations separately from app config changes;
  keep explicit buffer budgets and free-space alerts.
- **Enable end-to-end acknowledgements only on supported source/sink pairs.**
  A participating source waits until events are persisted to a durable buffer
  or accepted by the sink; with multi-sink fan-out, the worst result governs.
  Verify the source supports acknowledgements and watch validation warnings for
  ignored sink options. Some sources cannot acknowledge; Vector warns that
  silent data loss may occur. [Guarantees](https://vector.dev/docs/architecture/guarantees/) ·
  [Acknowledgements](https://vector.dev/docs/architecture/end-to-end-acknowledgements/)
- **Make retry semantics intentional.** Vector HTTP sinks retry some failures
  by default; an explicit small `retry_attempts` can exhaust during an outage
  and drop batches despite a disk buffer. HTTP 400 is normally not retried;
  cap record sizes and batch bytes so a bad record cannot repeatedly poison a
  shared batch. Use unlimited/default retries for durable sinks, add retry
  statuses such as HTTP 404/408/429/5xx when appropriate, and alert on
  unintentional discards. Use retry jitter when many replicas restart together
  to avoid thundering herds.
- **Prefer Adaptive Request Concurrency to static rate limits.** ARC adjusts
  HTTP concurrency from latency and response feedback, avoids overwhelming
  downstreams, and works with buffers for backpressure. Tune only when needed.
  [ARC announcement](https://vector.dev/blog/adaptive-request-concurrency/)
- **Batch and compress with the destination in mind.** Large batches amortize
  HTTP/object-store requests; short timeouts protect interactive latency.
  `max_bytes` guards memory and request size. Benchmark compression trade-offs
  (for example gzip for bandwidth vs CPU/latency).
- **Plan for version skew across Vector-to-Vector links.** `native_json`
  codec changed shape in 0.63; upgrade downstream consumers before producers
  for rolling upgrades, or use binary `native` with format compatibility when
  mixed versions must interoperate.

### Security and hardening

From the official [Hardening guide](https://vector.dev/docs/setup/going-to-prod/hardening/):

- **Data at rest:** enable whole-disk/storage encryption, disable swap, restrict
  the data directory to the Vector service account, encrypt external archives
  (S3/server-side encryption). Vector writes events to disk when disk buffers
  are enabled—encrypt/protect those volumes.
- **Data in transit:** official guidance is end-to-end TLS even for internal
  traffic, modern TLS versions, and redacting sensitive attributes. If
  in-cluster plaintext is used with NetworkPolicy/mesh isolation, document
  that accepted risk and restrict which workloads can reach the listener.
  Disable core dumps (`LimitCORE=0`/`RLIMIT_CORE=0`).
- **Configuration and process:** never put plaintext secrets in Vector config;
  restrict config directory permissions; do not run as root; give the
  service account write access only to the data directory; run as a single
  tenant; upgrade frequently for security/bug fixes; keep the management API
  bound to a trusted network/port and understand `vector top`/`tap` require
  it (it is disabled by default).
- **Network:** firewall/NetworkPolicy should allow only required source and
  sink paths. Keep unauthenticated management/metrics endpoints off public
  networks; use TLS/authentication where crossing trust boundaries.
- **Untrusted input:** cap field sizes, query parameters, User-Agent, header
  values, and batch sizes; redact by normalized key; avoid parsing/storing
  arbitrary deeply nested payloads you never query.

### Operations, validation, and monitoring

- **Validation and tests in CI:**
  - `vector validate --no-environment` catches schema/type/topology errors
    and ignored-field warnings without loading the environment; add
    `--deny-warnings` when the config is warning-clean (or use
    `--skip-healthchecks` when only endpoints are unreachable).
  - `vector test` runs topology unit tests and exits non-zero on failure.
  - Render Helm/Kustomize/templated configs before validating; test production
    and kind value overlays separately.
  - Check changelogs/upgrade guides before Vector version bumps: Vector is
    pre-1.0 and breaking changes happen in minor releases (for example 0.62
    config interpolation parsing order, 0.64 removed boolean shorthand and
    legacy source acknowledgements, deprecated nested OTel sink `protocol`).
- **GitOps and reloads:** treat Vector config as versioned code, keep component
  IDs meaningful and stable, review diffs, and use one change stream for
  cross-app wiring. Use `vector validate` before rollout and a health check
  (`/health`) for readiness/liveness. [Validating](https://vector.dev/docs/administration/validating/) ·
  [Management](https://vector.dev/docs/administration/management/)
- **Observe the pipeline itself** with `internal_metrics` and `internal_logs`:
  received/sent events and bytes, component errors, intentional vs.
  unintentional discards, buffer size/max/utilization, event lag, and CPU
  attribution (`measure_cpu_usage`). Export them to Prometheus or another TSDB
  and alert on sustained errors, buffer growth, stall/deadman conditions, and
  missing targets. [Monitoring Vector](https://vector.dev/docs/administration/monitoring/)
- **Control telemetry cardinality on Vector itself.** `kubernetes_logs`
  per-file metrics can retain file paths/pod names for every short-lived pod
  and grow agent memory and Prometheus series (Palark, Shivam Kumar). Prefer
  dropping the high-cardinality label at scrape time or via Vector config,
  and/or set `expire_metrics_secs` / `expire_metrics_per_metric_set`. Warning:
  expiry removes counter series entirely; PromQL `rate()`/`increase()` can
  return zero/gaps, so set expiry longer than the scrape interval and your
  alert/evaluation windows (or use per-metric-set expiries) and test alerts
  against absent series. Vector 0.64 fixed a memory leak in expiration's key
  cache, but unexpired unique label sets still accumulate.
- **Kubernetes control-plane and node safety:**
  - Avoid simultaneous agent restarts overloading the API server with pod
    `LIST`s; consider `use_apiserver_cache = true` (cache reads instead of
    etcd) and Kubernetes Priority & Fairness limits for Vector service
    accounts (Palark).
  - Mount `/var/log` read-only, give termination grace enough time to drain
    (120s), and protect reloader/config validation paths.
  - Watch node disk and file descriptors when sinks are slow: kubelet rotates
    files while Vector may still hold deleted/rotated handles
    (`rotate_wait_secs`, `glob_minimum_cooldown_ms`); let logs leave the node
    quickly and monitor free space/FDs. Verify behavior on the pinned version
    with short-lived pods, rotation, and sink outages.
- **Use the inspection tools:** `vector top` for live component rates and
  buffers, `vector tap` for sampling named outputs (including `.dropped`), and
  `vector test` for repeatable checks. Keep the API bound to a trusted
  network/port only.
- **Sizing starting points** from Vector's guidance: agents ≥ 2 vCPUs,
  aggregators ≥ 4 vCPUs, ~2 GiB RAM per vCPU, more memory with many in-memory
  sink buffers/batches. Rough throughput estimates: ~10 MiB/s/vCPU for
  unstructured logs (256 B events) and ~25 MiB/s/vCPU for structured logs
  (~768 B), metrics, and traces. Datadog's Observability Pipelines guide (a
  Vector-based worker) separately cites ~1 TB/vCPU/day for a 12-processor
  pipeline and recommends ≥2 GiB/vCPU, CPU-based autoscaling around 85%
  average with a 5-minute window, and modern high-network instances. Benchmark
  the real workload; treat all estimates as starting points. [Sizing](https://vector.dev/docs/setup/going-to-prod/sizing/)
- **Benchmark claims need context.** Upstream Criterion microbenchmarks measure
  VRL execution only, production stories often compare different hardware or
  configs, and vendor-run benchmarks have incentives and version lag. Record
  Vector/VRL version, config, event shape, hardware, and destination health
  with any performance number.

## Applying this to this repository

The Traefik access-log pipeline already reflects many of these lessons:

- **Separate source by trust/backpressure domain:** Traefik has a dedicated
  OTLP listener on port 4328, restricted to Traefik pods, so another pod cannot
  forge records and access-log backpressure cannot stall generic OTLP logs.
- **Normalize into a fresh, bounded schema:** VRL reads scalar attributes,
  checks required fields before coercion, uses built-ins (`split`, `is_ipv4`,
  `is_ipv6`, `decode_percent`, `map_values`, `truncate`), uses literal regexes
  and an explicit query redaction policy, and writes a fresh output object.
  It has no per-event env/network lookups; `drop_on_error`/`drop_on_abort` are
  explicit, and `drop_on_error` without `reroute_dropped` means 0.64 still logs
  and counts runtime errors while aborts are covered by intentional-discard
  alerting.
- **Durability choices are explicit:** per-sink disk buffers, `when_full:
  block`, acknowledgements where supported, unlimited/default retries with
  explicit retry statuses, and a 20 GiB PVC budgeted to 16 GiB of buffers plus
  4 GiB headroom. Access-log fields and sink batches are bounded to protect
  shared batches/disk space.
- **Destination contract is enforced:** Quickwit uses a strict nested mapping;
  tests check emitted leaves against mapping leaves, and alerting covers
  normalization aborts, indexing errors, stalls, errors, and buffer pressure.
- **Deadman and cardinality awareness:** target/stall alerts default absent
  series to zero; dashboards and alerts avoid turning high-cardinality
  access-log fields into labels.
- **Refactoring is tested:** the normalizer was checked with a 349-fixture
  differential run, and the repository fixture harness exercises protocol,
  null/missing, IP, redaction, and schema cases through `vector vrl`.

Adopted from this research:

- **Vector 0.64 validator and strict warnings.** The `mise` Vector pin was
  bumped from 0.63.0 to 0.64.0 (with `mise.lock`) to match the deployed
  release line, and CI now runs
  `vector validate --no-environment --deny-warnings`. That immediately caught
  the obsolete `mountPoints` key under `host_metrics.filesystem`; it is now
  the supported `mountpoints` key, so the mount-point exclusion is actually
  applied instead of being ignored.
- **Flat OTel sink protocol.** The agent and aggregator OpenTelemetry sinks
  now use the 0.64 top-level `protocol: http`, `uri`, `encoding`,
  `compression`, and `batch` form instead of the deprecated nested `protocol`
  block.
- **Bounded agent metric cardinality.** The agent sets
  `expire_metrics_secs: 600`: long enough for the 30s scrape and 5m alert
  lookbacks, short enough to drop stale per-file/pod series from short-lived
  pods.
- **Earlier short-lived pod discovery.** The agent sets
  `kubernetes_logs.glob_minimum_cooldown_ms: 30000` instead of the 60s default
  so new pod log files are picked up sooner without the overhead of a 10s
  filesystem/checksum scan interval.
- **Native topology and OTLP source tests.** CI now also runs Vector
  `[[tests]]` against the rendered aggregator config (canonical
  normalization, required-field abort, runtime conversion errors, invalid
  numeric/status aborts) and starts a temporary Vector process with the
  rendered OTLP source to verify protobuf decoding through the normalizer.
- **OTLP acknowledgements and Quickwit isolation.** All four OTLP sinks restore
  `acknowledgements.enabled: true`; Quickwit ingress is restricted by
  NetworkPolicy to the Vector aggregator (indexer), Grafana (searcher), and
  Prometheus metrics, and Quickwit pods/bootstrap Jobs are hardened under the
  restricted Pod Security Standard. Plaintext in-cluster transport and
  unauthenticated Quickwit REST remain documented accepted risks.

Remaining follow-ups and deliberate trade-offs:

1. **Review `rotate_wait_secs` and agent backpressure behavior.** The agent
   still uses the unlimited default for rotated file handles. Lowering it
   bounds node disk usage during a long aggregator outage at the cost of
   potentially skipping unread rotated logs; test the outage/rotation
   trade-off before changing it. Use `measure_cpu_usage: true` temporarily on
   `normalize_traefik_access` or the sinks if CPU attribution is needed; don't
   leave instrumentation on without checking its overhead.
2. **Error routing semantics if adding dead letters.** If
   `reroute_dropped: true` is added later, monitor the `.dropped` output with
   its own metric/alert because routed errors stop incrementing
   `component_errors_total` on 0.64+. Until then, current error/discard alerts
   cover loss directly.
3. **Durability and HA remain bounded by topology.** A single aggregator
   replica and StatefulSet PVC survive pod restarts but not replica/PVC loss,
   and a full disk makes Vector fail closed. The current alert set watches
   buffer utilization; also alert on actual PVC/filesystem free space and
   consider multiple aggregators behind an L4 load balancer or Kafka/queue if
   access-log durability becomes a strict SLO.
4. **Review trust boundaries and transformation placement periodically.**
   In-cluster OTLP and Quickwit HTTP links are plaintext under NetworkPolicy
   isolation (documented as accepted risk); the official hardening guide
   recommends end-to-end TLS even internally. Revisit if the cluster threat
   model changes (see residual risks in the pipeline docs), and revisit
   whether Quickwit or another backend can natively parse/route some VRL work
   later (as Binance did).

## Source list

Official Vector and VRL:

- [Vector documentation](https://vector.dev/docs/) and [configuration reference](https://vector.dev/docs/reference/configuration/)
- [VRL reference](https://vector.dev/docs/reference/vrl/), [functions](https://vector.dev/docs/reference/vrl/functions/), [errors](https://vector.dev/docs/reference/vrl/errors/), [expressions](https://vector.dev/docs/reference/vrl/expressions/)
- [VRL design principles](https://github.com/vectordotdev/vrl/blob/main/DESIGN.md) and [VRL changelog](https://github.com/vectordotdev/vrl/blob/main/CHANGELOG.md)
- [Going to production: architecting](https://vector.dev/docs/setup/going-to-prod/architecting/), [high availability](https://vector.dev/docs/setup/going-to-prod/high-availability/), [sizing](https://vector.dev/docs/setup/going-to-prod/sizing/), [hardening](https://vector.dev/docs/setup/going-to-prod/hardening/)
- [Buffering model](https://vector.dev/docs/architecture/buffering-model/), [end-to-end acknowledgements](https://vector.dev/docs/architecture/end-to-end-acknowledgements/), [guarantees](https://vector.dev/docs/architecture/guarantees/), [pipeline model](https://vector.dev/docs/architecture/pipeline-model/)
- [Unit tests](https://vector.dev/docs/reference/configuration/unit-tests/), [validating](https://vector.dev/docs/administration/validating/), [monitoring](https://vector.dev/docs/administration/monitoring/), [management](https://vector.dev/docs/administration/management/), [CLI reference](https://vector.dev/docs/reference/cli/), [global options](https://vector.dev/docs/reference/configuration/global-options/)
- [Remap transform reference](https://vector.dev/docs/reference/configuration/transforms/remap/)
- [Vector 0.63.0 release notes](https://vector.dev/releases/0.63.0/), [Vector 0.64.0 release notes](https://vector.dev/releases/0.64.0/), [Highlights - December 2026](https://vector.dev/blog/highlights-december-2026/)
- [Adaptive request concurrency](https://vector.dev/blog/adaptive-request-concurrency/), [First-class Kubernetes integration](https://vector.dev/blog/kubernetes-integration/), [Monitoring per-component memory usage](https://vector.dev/blog/tracking-allocations/), [Vector Remap Language announcement](https://vector.dev/blog/vector-remap-language/)
- [Datadog Observability Pipelines: Best Practices for Scaling Observability Pipelines](https://docs.datadoghq.com/observability_pipelines/scaling_and_performance/best_practices_for_scaling_observability_pipelines/)

Upstream VRL/Vector optimization issues and PRs:

- [vrl#914: get_env_var caching and production CPU impact](https://github.com/vectordotdev/vrl/issues/914)
- [vrl#110: compiler optimization pass / match_any motivation](https://github.com/vectordotdev/vrl/issues/110)
- [vrl#1811: precompute parse_regex capture info](https://github.com/vectordotdev/vrl/pull/1811), [vrl#1798: parse_regex_all literal concurrency](https://github.com/vectordotdev/vrl/pull/1798), [vrl#1784: truncate suffix optimization](https://github.com/vectordotdev/vrl/pull/1784)
- [vrl#1932: for_each optimization](https://github.com/vectordotdev/vrl/pull/1932), [vrl#1953: merge optimization](https://github.com/vectordotdev/vrl/pull/1953)
- [vrl#1984: variable subpath reads](https://github.com/vectordotdev/vrl/pull/1984), [vrl#1987: cached query paths](https://github.com/vectordotdev/vrl/pull/1987), [vrl#2002: skip unused assignment clones](https://github.com/vectordotdev/vrl/pull/2002)
- [vrl#2050: optional PCRE2 JIT and shared captures](https://github.com/vectordotdev/vrl/pull/2050), [vector#27227: configurable regex engine](https://github.com/vectordotdev/vector/pull/27227), [vector#27121: production performance patch stack](https://github.com/vectordotdev/vector/issues/27121)
- [vector#15079: regex Arc in VRL](https://github.com/vectordotdev/vector/pull/15079), [vector#10202: parse_groks precompiled lookup paths](https://github.com/vectordotdev/vector/pull/10202), [vector#15681: regex pattern expressions](https://github.com/vectordotdev/vector/pull/15681)
- [vector#26649: VRL query performance bump](https://github.com/vectordotdev/vector/pull/26649), [vector#20555: remap compile caching](https://github.com/vectordotdev/vector/pull/20555), [vector#27200: avoid output-port VRL compile](https://github.com/vectordotdev/vector/pull/27200), [vector#27300: share transform/VRL definitions across batches](https://github.com/vectordotdev/vector/pull/27300)
- [vector#12634: misdiagnosed del() slowdown](https://github.com/vectordotdev/vector/issues/12634), [vector#9967: historical VRL regex performance regression](https://github.com/vectordotdev/vector/issues/9967), [vector#14898: historical regex/template contention](https://github.com/vectordotdev/vector/issues/14898)

Production stories, articles, and benchmarks:

- [Zerodha: Logging at Zerodha](https://zerodha.tech/blog/logging-at-zerodha/)
- [Licious: Beyond the Log Line — Moving Licious to Vector and VictoriaLogs](https://www.licious.in/tech-blog/beyond-the-log-line-moving-licious-to-vector-and-victorialogs)
- [Shivam Kumar: Logs as a Pipeline, Not a Pile — Running Vector on Kubernetes](https://www.kshivam.com/blog/vector-kubernetes-logging-pipeline)
- [Palark: Collecting logs in Kubernetes with Vector](https://palark.com/blog/vector-log-collection-kubernetes/) and [NETWAYS OSMC 2023 summary](https://blog.netways.de/blog/2024/06/14/osmc-2023-making-your-kubernetes-based-log-collection-reliable-durable-with-vector/)
- [Chick-fil-A Engineering: Observability at the Edge](https://medium.com/chick-fil-atech/observability-at-the-edge-b2385065ab6e)
- [HashiCorp: HCP Vault Observability at Scale Using Datadog's Vector](https://www.hashicorp.com/en/blog/hcp-vault-observability-at-scale-using-datadog-s-vector)
- [Railway: How We Rebuilt Our Log Storage and Search Infrastructure for Scale](https://blog.railway.com/p/building-logs-v2)
- [Coc Coc Engineering: Quick words on Vector](https://medium.com/coccoc-engineering-blog/quick-words-on-vector-c18eb3ed4633)
- [Vladimir Dubov: Cutting Cloud Costs — Migrating from Fluentd to Vector.dev](https://vdubov.dev/posts/fluentd-to-vector/)
- [Naufal Al Hakim: Centralized Logging in Kubernetes with Vector](https://medium.com/@hakimnaufal/centralized-logging-in-kubernetes-with-vector-0324475e9b55)
- [Mahmood Rahimi: Replacing Datadog Agents with Vector and saving $$$](https://medium.com/@mahmood1/replacing-datadog-agents-with-vector-and-saving-4f231cd8379e)
- [Sean K. Liao: vector.dev experience report](https://seankhliao.com/blog/12022-12-29-vector.dev-experience-report/)
- [Quickwit: How Binance built a 100PB log service with Quickwit](https://quickwit.io/blog/quickwit-binance-story)
- [Quickwit: How Kalvad scales log management while reducing TCO by 10x](https://quickwit.io/stories/kalvad-migration)
- [Who's using Vector in production?](https://github.com/vectordotdev/vector/issues/790)
- [VictoriaMetrics: Benchmarking Kubernetes Log Collectors](https://victoriametrics.com/blog/log-collectors-benchmark-2026/)
