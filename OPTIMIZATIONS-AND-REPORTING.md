# Collector optimization and reporting — package v3

Reviewed December 17, 2026 against [3bcb999](https://github.com/datasite-it/app-catalog/commit/3bcb99904730ffc410b5954ddd6d01c308db07fc), 23 commits after package v2. This is the source bundled in v3, with migrations through 0087. Local results are in [VALIDATION.md](VALIDATION.md); no recipient deployment or production performance measurement was performed.

## What changed

| Area | Current behavior | Administrator implication |
|---|---|---|
| Scheduler | Eight versioned daily job definitions; registered collector.run command; immutable occurrences | Preview and save schedules in Administrator → Scheduler; do not rewrite already accepted work |
| Event windows | since_last_success, lookback, fixed UTC; frozen per run | Choose an explicit available window for older gaps; saving a profile does not collect |
| Endpoint | Resumable private daily preparation and bounded final window cutover | Resume the owning run; completed receipts and private work survive failed cutover |
| Identity | Raw rows, weighted counts and independent proof must agree | Transient mismatch retries the exact interval; persistent mismatch remains a failure |
| Graph relationships | Independent frozen snapshots of configured navigation properties | Empty parent deltas do not hide ownership changes; Unknown is not ownerless |
| Reporting | Group Activity joins accepted Entra, AD, assignments, app activity and query evidence | Keep configured access, observed app activity and directory references distinct |
| Cancellation | Terminal cancellation of safe inactive Queued/Failed jobs | Use an exact ID and reason; active or partially publishing owners must be resumed instead |
| Availability | Two replicas per web/controller role and transaction-scoped leadership | Provision three eligible nodes for a surge; verify live placement and failover separately |

## Collection windows and repeatability

The shared hunting policy applies to Endpoint, Identity Logons/Queries, Peripherals and Binary evidence. New profiles default to `settings.window: {"mode":"since_last_success"}`. The start boundary comes from accepted coverage for the same source, tenant and compatible scope, not job completion time or the newest observed event. No compatible coverage means an initial 24-hour window. Binary tracks boundaries per device bucket.

Examples of the window object inside a source's `settings`:

```json
{"window":{"mode":"lookback","hours":48}}
```

```json
{"window":{"mode":"fixed","from_utc":"2026-12-15T00:00:00Z","to_utc":"2026-12-16T00:00:00Z"}}
```

Only uncovered intervals within the requested range are fetched. Accepted intervals are not automatically reread for late arrivals. Planning respects provider availability: up to 720 hours for Endpoint/Peripherals/Binary, 696 hours for Identity with its two-hour ingestion delay. A saved fixed range stays fixed until changed. Older frozen profiles and execution plans preserve their former bounds. Collection windows do not change the Endpoint reporting window, local evidence retention, Cloud Apps P30D snapshots or M365 rolling periods.

Scheduled `collector.run` arguments may contain per-source `windows` and `m365_periods`; these overrides are frozen without changing saved connector profiles. This revision does not add a unified manual Web/API/MCP one-time window-override interface. The existing MCP queue schema must not be extended by assumption.

## Scheduler and the daily chain

`application/config/scheduler.json` is the bundled default. `collection.nightly_settings` stores current JSON/version; `collection.nightly_slots` stores each occurrence's definition and configuration version. The schema supports daily IANA timezones, local anchors, elapsed-minute delays, catch-up cutoffs and deadlines. It is not arbitrary cron or arbitrary shell execution.

| Job | Earliest Chicago time | Required chain |
|---|---|---|
| Entra | 01:00 | Directory collection and authority follow-ups |
| Identity | 01:00 | Entra |
| Apps | 02:00 | Entra; successful Identity is no longer a prerequisite |
| M365 | 03:00 | Entra |
| Devices | 01:00 anchor | Entra and Apps; actual start waits for them |
| Jira | 02:00 | Apps |
| Binary | 03:00 | Devices, Jira and M365 |
| Endpoint | 03:00 | Binary; isolated final lane |

These are earliest times, not completion promises. Source claims, command readiness and overlap rules still apply. An active Identity run may still overlap-block Apps; the removed dependency prevents a failed Identity outcome alone from skipping Apps. A legacy or current Endpoint owner continues to fence Endpoint publication, but does not by itself block the next core daily chain. Older Apps Endpoint follow-ups retain their own identity and recovery history.

Both `NIGHTLY_COLLECTION_ENABLED=true` and saved JSON `enabled:true` are required. The package keeps the environment switch false. The web pane displays the state last reported by the controller; preview/save reject an unknown controller state. Preview is non-executing. Saves require root/DSUS administrator, permissions.manage, reason, version and normal request verification. Stale versions return 409 without discarding the draft. Configuration changes affect future occurrences; disabling/removing jobs pauses unaccepted reservations while accepted runs continue.

The scheduler acknowledges an already accepted durable command before expiry checks on restart. Missed occurrences are not replayed as duplicate jobs. Migration 0087 changes only the exact old shipped dependency policy, preserving customized JSON and frozen occurrences. Health displays at most 30 recent jobs, checkpoint metadata and heartbeat state; it is not an external paging integration.

## Bounded publication and recovery

Migration 0084 introduces private Endpoint day preparation keyed by run and object, with child identity contributions and prepared-key flags. Each batch handles at most 500 identities and commits preparation progress. Final daily publication changes the accepted fact, compact indexes, audit and receipt atomically. Digest, tenant and accepted-generation mismatches fail closed.

Migration 0086 similarly bounds final reporting-window cutover statements to 500 prepared identities. All final batches, manifest, audit, receipt and checkpoint remain in one transaction; a later failure rolls back the whole cutover while earlier daily receipts and private preparation survive. This does not raise the statement timeout or impose a total-run deadline. The older SQL entry point remains available for compatibility, but arbitrary mixed application versions are not certified.

Identity collection reconciles physical rows, weighted occurrences and invalid counts against independent proof. A mismatch discards the unaccepted interval reads and retries that exact frozen interval at most twice, after one and two seconds. Persistent mismatch fails with interval and count context; successful partitions remain reusable. The 1,024-request budget remains. Bounded automatic same-run recovery still requires eligible exit 75, a free run lock and its existing retry limit.

## Graph relationships and Group Activity

The package bundles connector-calls.json, graph-relationships.json and scheduler.json. Groups support configured owners/members presence; Enterprise supports service-principal owners and a separate application-registration owner profile. The relationship snapshot is independent of base-object delta and uses the frozen recipes for retained parent IDs. Resume verifies and reuses the saved snapshot, including Unknown outcomes. An absent legacy registration relationship field does not silently add a new read; an explicit empty array disables projection on the next new run.

Owner names, unreadable-name counts and relationship status are projected onto existing parent evidence records. No new relationship table or child-ID inventory is introduced. Graph-visible evidence distinguishes Observed, NotReturned and Unknown. NotReturned requires a complete empty result and matching `empty_when` criteria; it does not establish authoritative ownerlessness. The default assessed cohort is cloud-only, non-mail-enabled security groups. Use that cohort for the Graph-visible ownership metric and show Unknown/excluded groups separately.

Assignments and Provisioning now take parent IDs from accepted Enterprise prerequisites, avoiding a broad discovery call missing from frozen request profiles. Existing durable plans are reused. New parents arrive through a later Enterprise collection; accepted empty inventories are valid and invalid/missing inventories fail closed.

Group Activity is an approved read-only binding in the existing dashboard renderer, shipped as `application/web/dashboards/group-activity.json`. The API is `GET /api/insights/dashboard/groups`; the JSON editor allows approved widgets, chart types, columns, 7/30/90-day query lookback and inventory-origin filters. It checks insights.read, evidence.read, collection.read and ad.read, and is root-only through Classic AD's scope gate.

Local release checks found that the source registered the handler but omitted its GET capability contract, blocking even administrator requests with 403. The recipient preparation adds that specific read contract and preserves the handler's source permissions. It also includes the relationship JSON in the Docker build allowlist. Both package-only changes are recorded in [SOURCE-EDITION.md](SOURCE-EDITION.md); the upstream repository remains unchanged.

Only a unique SID joins a currently synced Entra group to a Classic AD group. Unmatched groups and ambiguous SIDs remain visible. Configured access uses accepted group GUID assignments. App activity is app-wide accepted 30-day sign-in evidence, not proof of a group's access or membership use. Identity queries match an entire unique SID or exact distinguished name; names, substrings and ambiguous identifiers are not promoted to group references. Query references are not authentications or grants. Missing observations and partial coverage do not mean unused. Reads have explicit dataset caps and a database statement timeout; successful local fixtures are not a production latency benchmark.

## Deployment and collateral

V3 uses two replicas per web/controller role, maxUnavailable 0 / maxSurge 1, required same-role node anti-affinity and minAvailable 1 disruption budgets. Three eligible nodes are the foundation minimum/default. PostgreSQL advisory leadership serializes root/tenant reconciliation, and existing run/source locks remain the write fences. Gateway, OAuth, resolver and database remain single instances in this package; two application replicas alone do not provide end-to-end HA.

Deploy the migration, web and collector/worker release together after recipient acceptance. Retain the recipient-v1 database edition marker and schema-only seed exclusion. No production image or original database is interchangeable with this recipient build.

The existing [engine illustration](collateral/EUX-5334-engine-exploded.png) remains useful for profiles → frozen jobs → calls → accepted evidence. Its original draft banner/counts are historical. Add Scheduler, bounded preparation and Group Activity to the walkthrough using this guide; the older SVG/PPTX/Word compilations have not been regenerated in this refresh.

Source references: [stability](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/docs/COLLECTOR-STABILITY.md), [scheduler](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/docs/SCHEDULER-ADMINISTRATION.md), [Group Activity](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/docs/GROUP-ACTIVITY.md), [remaining generic-engine scope](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/docs/JSON-COLLECTOR-ACCEPTANCE.md).
