# Current collector architecture and MCP capabilities

Reviewed December 17, 2026 against [repository revision 3bcb999](https://github.com/datasite-it/app-catalog/commit/3bcb99904730ffc410b5954ddd6d01c308db07fc). This revision is 23 commits ahead of the December 11 v2 baseline.

**Package v3 now bundles this reviewed source.** Its source lock, 388-file application manifest, templates and renderer are updated together. The database lineage remains recipient-v1. Prior v1/v2 validation remains historical; current local results are in [VALIDATION.md](VALIDATION.md). No deployment has occurred.

## December 17 optimizations

The [optimization and reporting guide](OPTIMIZATIONS-AND-REPORTING.md) is the current contract for JSON scheduling, event windows, cancellation, Endpoint daily/window preparation, Graph relationship reporting and Group Activity. Scheduler is the seventh Administration tab. Two web/controller replicas use database-backed leadership; gateway/auth/database availability remains unchanged.

## Architecture now

| Component | Current responsibility and boundary |
|---|---|
| Web/API service (`serve`) | Existing browser experience, native MCP authentication, permission-checked business APIs, dashboards, job requests and setup validation requests |
| Collection service (`serve-service`) | Existing /service interface and configuration APIs; dispatcher, capacity/source ownership, nightly chains and worker launch |
| Collection worker Jobs | Frozen configuration and prerequisite generations; provider authentication; bounded reads, staging, publication, receipts and recovery |
| Jamf validation worker | Fixed `jamf-check --id UUID` task with credentials; one-sample setup validation, separate from inventory collection |
| PostgreSQL | Accepted evidence and retained history, compact reporting indexes, job/configuration snapshots, source claims, checkpoints, permission policies and audits |
| Entra / Key Vault | Distinct caller authentication and upstream collector identities; existing secret references rather than secrets in configuration JSON |
| GitOps image pins | Independent web/migration and collector/worker versions; coordinated updates when a feature spans both |

The UI's five Collection Service tabs and seven Administration tabs remain the management surfaces. New source editors and full JSON profiles are within existing setup/shape controls; a new Azure deployment wizard is not implied.

The current production overlay has two aliases. The web alias also supplies the migration Job; the collector Deployment supplies `DELTA_JOB_IMAGE` for newly launched workers. Default builds update only web/migration. An explicitly coordinated build uses `include_collector=true` and the exact reviewed `expected_sha` to update both. Existing Jobs retain their own image and saved configuration.

At the reviewed GitOps revision, both aliases select tag `0.1.0-53c6169-b513` and digest `sha256:dbd5cc7a5d487648722269074acd4de79248e1afe9300681c56f28d657f76af7`. This is repository desired state, not a check of Argo, pods, database migrations or provider execution. [Overlay](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/k8s/overlays/prod/kustomization.yaml), [migration alias](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/k8s/overlays/prod/migration-image.yaml).

## Configuration is an executable, versioned contract

Collector Editor is explicitly granted through Administration → Permissions. It supplies `collection.read` and `collection.sources.edit`; Administrator, Editor and Viewer do not inherit source editing. Existing role membership, user/group policies, replacement policies, workspace restrictions, read-only mode and request verification still apply. Additive user grants and named role-grant bookkeeping are now represented by migrations 0080/0081.

**Source settings → Shape → Edit JSON configuration** returns full authoritative profiles: inventory catalog layouts/rules, staged definitions, connection settings, native scopes, Jira settings and Jamf settings. It preserves nested fields and uses preview, current versions and conflicts rather than silently overwriting a stale save. Inventory catalog and Jira still require their additional root administrator gates; Collector Editor alone does not unlock every profile.

The new `api_calls` entries are executable recipes. They include provider, method, relative route, repeated query pairs, body, required/additional fields and pagination. Graph, Defender, Exchange, Jira and Jamf bind validated runtime placeholders into the frozen recipe. The baseline is `config/connector-calls.json`, which is included in this application build context.

Supported changes include additional selected fields and bounded options, not arbitrary APIs or shell execution. Typed adapters constrain routes, methods, required fields, identity/time filters and pagination. Missing configured operations fail before sending. Provider origins, credential acquisition and uncredentialed report downloads remain controlled by the transport. Adding an upstream field does not automatically add a report column or backfill accepted records.

New jobs atomically save `collection.runs.configuration`: schema version, effective/requested sources, M365 periods and full profile versions/recipes. Resume and follow-ups use that saved contract. Older jobs use explicit compatibility handling; current settings are not presented as their historical requests. Saving or previewing configuration neither queues collection nor resets evidence/checkpoints. [Editor](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/docs/COLLECTOR-EDITOR.md), [recipes](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/docs/CONNECTOR-REQUEST-PROFILES.md), [job contract](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/src/job_configuration.rs).

### Scope and repeatability

- Defender Endpoint `domains: null` uses catalog-derived selection. Explicit domains are a normalized, unique set of 1–5,000 DNS names; URLs, IPs, wildcards and query text are rejected. Interval reuse requires the same normalized selection. Preview distinguishes reusable coverage from backfill; upstream expiry remains a real gap.
- M365 supports D7, D30, D90 and D180. The saved default initially selects D7. An explicit job `m365_periods` overrides that job only; otherwise the current enqueue code freezes the saved M365 scope, including for nightly enqueue.
- Defender event sources now support since_last_success, lookback and fixed UTC windows. Incremental bootstrap is 24 hours without compatible accepted coverage. Other snapshot sources retain their adapter-specific contracts; see the current optimization guide.

**Correction to older source prose:** some M365 documentation and tool descriptions still say every future scheduled run remains D7. At this revision, scheduler collector.run commands can explicitly set m365_periods. Without an override, enqueue uses the saved scope. Keep that scope at D7 when the intended nightly policy is D7. An explicit one-off four-period capture does not itself change the saved scope. [Enqueue implementation](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/src/delta.rs), [nightly dispatcher](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/src/nightly_collection.rs).

## Recovery preserves the owning run

Source claims, frozen prerequisite generations, staged-file hashes and per-partition/device receipts remain the basis for repetition. Accepted work survives a later failure, and a Partial source is not Complete merely because rows exist.

A watchdog detects 30 minutes without completed API/database work or explicit progress; that is an inactivity limit, not a total job-runtime cap. Confirmed terminal exit 75, after the run lock is free, permits same-run recovery after five minutes, at most three times. Ordinary validation failures, OOM failures and exhausted recovery remain visible for operator review. Transient failures use this path only after their local retry budget. Failed owners with durable work continue to block competing writers. Deployment does not indiscriminately restart failed jobs.

Prerequisite capture has an operation budget and bounded SQL statements. Endpoint publication now batches summary maintenance, skips equal summaries and preserves resumable interval/window progress. These changes do not authorize evidence deletion, a replacement baseline or arbitrary maintenance. [Job/recovery contract](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/docs/COLLECTION-JOBS.md), [watchdog](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/src/collector_watchdog.rs).

## New and expanded evidence

| Area | Source, retrieval and storage | Interpretation |
|---|---|---|
| M365 archive | Seven Graph report families; selected D7/D30/D90/D180; `m365/Snapshots` receipts and `SnapshotRows` payloads in the shared store | Exact capture and refresh dates; rolling periods are not daily history |
| Defender authentication | `defender_identity_logons` → IdentityLogonEvents through Graph security/runHuntingQuery | Physical rows and weighted EventCount are separate quantities |
| Defender directory queries | `defender_identity_queries` → IdentityQueryEvents through the same hunting API | Queries and authentications must not be added together as LDAP sessions |
| Jamf inventory | Optional `jamf_devices`; direct Pro or regional Platform Gateway; compact device/software profiles and run/device receipts | Namespaced native identity; unmatched Macs remain visible |
| M365 reporting | Exact-snapshot comparison, raw rows, archive-size evidence, adoption overview and retained-capture trends | Unknown is not zero; overlapping client/period counts are not distinct totals |

### M365 periods, archives and retention

The seven reports are Teams user activity, Teams team activity, Teams device usage, SharePoint user activity, SharePoint site usage, OneDrive account usage and Exchange mailbox usage. Seven report-period requests cover D7; 28 cover all four periods, before transport retries. Current subscription inventory is a separate read without a period parameter.

Each report payload and capture receipt publishes atomically with provenance, status and hashes; identical payloads can share an ID. Same-run resume reuses staged responses, including recorded upstream unavailability; a fresh run is needed for a new observation. Invalid metadata or unavailable/empty-unverified responses remain explicit gaps. Period captures do not advance daily activity coverage.

The archive retention policy keeps the 30 newest complete D7 jobs plus 51 older Sunday nightly jobs, with longer-period captures retained separately. Sunday identity comes from the durable America/Chicago schedule slot, not the actual UTC capture date. Protected incomplete work and other legacy evidence are not displaced. Eligible D7 expiry removes receipts and unreferenced payload/history copies with an audit event. This is a specific exception to a blanket “never purge anything” explanation of additive collection. Logical payload bytes, ingestion volume and physical database allocation are different measures.

The M365 adoption dashboard reads selected indexed payload partitions. Its trend is bounded to 90 successful captures per period. Chart/theme changes and CSV/PDF output do not collect additional history. The `m365-adoption` JSON source supports approved themes and compatible chart types; it does not accept arbitrary SQL, scripts or remote CSS. [Archive](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/docs/M365-SNAPSHOT-ARCHIVE.md), [dashboard](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/docs/M365-ADOPTION-DASHBOARD.md).

### Identity evidence

Both Defender identity sources use the existing Graph `ThreatHunting.Read.All` grant and require actual Defender for Identity table availability. Their planning horizon is at most 696 hours ending two hours before planning; new profiles default to since_last_success with a 24-hour bootstrap when no compatible accepted coverage exists. Lookback/fixed windows are explicit; intervals are at most one day before further splitting. Size-bound responses subdivide; independent counts and weighted totals must reconcile. Duplicate physical observations retain deterministic duplicate ordinals.

Accepted identity data remains in the shared source store, with `source_identity_events` as its transactional compact reporting index. LDAP filters describe observed protocol/logon/port evidence, not packet counts, encryption assurance or complete DC coverage. The two-hour lag is not proof that late arrivals are complete. No automatic 48-hour replay is implied. [Identity contract](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/docs/DEFENDER-IDENTITY.md).

### Jamf

Jamf needs its own read-authorized API client and an existing Key Vault secret reference, not an added Graph permission. The worker identity used for collection and validation must be able to read that designated secret. The package supplies a separately applied secret-scoped grant module; see [deployment instructions](DEPLOYMENT.md).

Direct Pro uses its validated instance origin and `/api/` paths. Platform Gateway uses a supported regional origin and `/pro/` paths, with exactly one Environment or Tenant context UUID. That Jamf context is distinct from the workspace's Entra directory ID. Tokens, recovery keys and extension-attribute scripts are not configuration/evidence exports.

Only an explicitly verified Entra-device-ID extension attribute can establish the supported Entra join. UDID, serial, device name and email are not automatic join keys. Per-device transactions and membership reconciliation preserve earlier evidence; confirmed absence under the same configuration can retire an association while retaining history.

Validation is asynchronous: the web/MCP request saves a check; the dispatcher launches a credential-enabled worker; callers poll its ID and saved configuration version. A four-minute execution bound and five-minute missing-result cutoff apply to this setup probe, not to full inventory collection. Validation does not publish inventory. Readiness is a versioned policy result with unknown/not-applicable states, not a compliance or experience score. [Jamf contract](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/docs/JAMF-COLLECTOR.md).

## MCP capability and authorization changes

V3 adds cancel_collection_job: root/DSUS administrator with collection.write, exact inactive run ID and a reason. Active/launching workers and partial publication are rejected; cancellation is terminal and audited. No scheduler-specific MCP tools or unified manual window-override workflow were added. Generic dashboard tools can consume the approved Group Activity binding with its underlying source gates.


The v2 source comparison found **21 added named tool definitions**, retained in v3, in `mcp_platform.rs`. They supplement existing collection queue/resume, business reporting, workflow writes and guarded administration tools.

| Tool family | Names | Gate / effect |
|---|---|---|
| M365 archive (5) | `m365_report_catalog`, `m365_snapshots`, `m365_compare_snapshots`, `m365_snapshot_rows`, `m365_archive_storage` | insights.read + evidence.read; scoped reads and provenance |
| M365 adoption (2) | `m365_adoption_dashboard`, `m365_adoption_trend` | insights.read + evidence.read; bounded overview/trend reads |
| Identity reporting (2) | `identity_report_catalog`, `identity_activity_report` | insights.read + collection.read; authentication/query datasets and coverage |
| Jamf reads (3) | `jamf_configuration`, `jamf_computers`, `jamf_computer` | Configuration read: collection.read; computer evidence: evidence.read; workspace checks |
| Jamf setup (2) | `configure_jamf`, `validate_jamf` | Explicit collection.sources.edit; save versioned references or queue a setup check |
| Source editing (4) | `collector_source_definitions`, `add_collector_source`, `update_collector_source`, `configure_collector_source` | Explicit collection.sources.edit; root/DSUS control plane |
| Full profiles/scopes (3) | `collector_configuration_profiles`, `preview_collector_configuration`, `update_collector_scope` | Explicit collection.sources.edit; root/DSUS and profile-specific gates |

The existing `collection_jobs`, `collection_job` and `collection_plan` are reads. Existing `queue_collection_job` and `resume_collection_job` require collection.write **and** administrator role. A queue request creates a new job; inspect status before retrying an uncertain response. Source editing does not grant execution, scheduling, secret retrieval or permission administration.

The scope remains `mcp.read`, but that name does not guarantee a read-only tool set. Discover the actual authorized tools and schemas. The prior handoff's blanket statement that collection execution and connector configuration were not exposed is corrected: queue/resume already existed, and source/configuration tools are now expanded. Some older static server descriptions still lag the adapter catalog.

Native Entra authentication remains delegated-user based with audience, tenant, scope, approved-client, enabled-user and accepted-evidence checks. The recipient package now emits the group-claim/`MCP_*_GROUP_ID` wiring, documented in [the Analytics API handoff](MCP-Setup-Analytics-API.md). No new auth mode was inferred from the added tools. [Adapter catalog](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/src/mcp_platform.rs), [HTTP permission contracts](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/src/access.rs).

## Recipient v3 implementation and acceptance

Source preparation includes the recipe, scheduler and relationship catalogs, current web assets and migrations through 0087 while retaining the seed exclusion and recipient guard. Entra emits the native MCP group claims and group IDs; the renderer consumes them. Schema v3 configuration retains webImage and collectorImage digest inputs and requires nodeCount of at least three for the web/controller replica policy. Optional provider access is a separately applied secret-scoped module. See [SOURCE-EDITION.md](SOURCE-EDITION.md) for the package-only Docker allowlist and Group Activity read-contract corrections.

[VALIDATION.md](VALIDATION.md) records local checks. Recipient sign-in, token group claims/overage, worker federation, provider permissions/licenses, private networking, restore rehearsal and real data remain future acceptance work. Collector Editor feature access requires an explicit administrator policy grant; infrastructure does not grant it automatically.

[Connector engine illustration and presenter notes](collateral/README.md) explain profiles → frozen jobs → validated provider requests → accepted evidence. The image's original draft banner is retained as historical context.
