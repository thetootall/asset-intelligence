# Fresh-tenant acceptance record

> **Package v3 — December 17, 2026:** Source 3bcb999, migrations through 0087, Scheduler administration, collection-window controls, guarded cancellation, Group Activity reporting and coordinated two-replica web/controller availability. Database edition remains recipient-v1. See [VALIDATION.md](VALIDATION.md). **Not deployed.**

Status: **pending — no Azure deployment performed**.

For a future current-source release, additionally verify recipe/profile round trips and conflicts, explicit Collector Editor grants, frozen resume/follow-up configuration, exit-75 recovery limits, M365 saved-period precedence and retention, identity count reconciliation, Jamf worker validation and per-device receipts, and independent web/migration versus collector image pins. These gates do not claim those capabilities exist in the old bundled binary.

| Check | Expected result | Recorded result |
|---|---|---|
| Azure resource ownership | Dedicated recipient resource group, expected IDs, correct tenant/subscription, no original resource references | Pending |
| AKS and CSI | OIDC/workload identity enabled; vault private DNS and CSI mounts succeed; file claims bind | Pending |
| Image provenance | Recipient manifest and actual image digest match the reviewed release | Pending |
| Bootstrap and migration | Marked fresh DB, runtime login works, schema through 0087, no original approval seed rows | Pending |
| Browser sign-in | Assigned administrator signs in; unassigned and wrong-tenant accounts are denied | Pending |
| Collector tabs | Collection, Changes, Sources, Dependency map, Setup & imports display and their APIs respond under intended policy | Pending |
| Administrator tabs | Permission Manager, Request Activity, API Contracts, Tenant Workspaces, MCP Access, Database display and enforce roles | Pending |
| Fine-grained permissions | Recipient group IDs/names resolve; editor/viewer/admin checks and policy preview behave as intended; forged headers fail | Pending |
| Perimeter | Direct public backend access absent; HTTPS certificate valid; cookie flow works; HTTP redirects | Pending |
| No implicit execution | No collection run or nightly schedule was started by installation | Pending |
| First selected collection | Reviewed plan; actual Graph calls succeed; recipient evidence accepted with provenance; denied endpoints are reported | Pending |
| Repetition and recovery | Repeated collection respects current source ownership/windows/checkpoints; selected failure/resume does not reseed unrelated data | Pending |
| MCP | Metadata works; missing/wrong audience/scope tokens denied; authorized real client succeeds only after policy is enabled and users are accepted | Pending |
| Native MCP role mapping | Configure resource-token group claims and MCP_VIEWER_GROUP_ID (or reviewed equivalent); verify the actual token maps to the intended application role. Base renderer does not emit this mapping. | Pending |
| Optional integrations | Exchange authorization/Jira credentials and licenses verified only for enabled integrations | Pending |
| Operations | Backup restore, credential/certificate rotation, alerting and capacity tested before production classification | Pending |

Local checks in VALIDATION.md do not replace these tests. Record actual evidence without tokens, secrets or unnecessary personal data. A blank or pending row is not a pass.


## V2 acceptance additions

- Verify both explicit image pins and the actual image on a newly launched worker; existing Jobs retain their own image.
- Verify native MCP SecurityGroup claims and all three role mappings; exercise overage and denied-user/client cases.
- Grant Collector Editor explicitly; verify profile preview/save/409 handling and a job’s immutable configuration.
- Verify configured Jamf provider context, worker secret read, asynchronous readiness and inventory publication separately.
- Exercise M365 retained captures, identity hunting availability, bounded recovery and a restore rehearsal with recipient data.

All checks above remain pending in a real recipient tenant.

## V3 acceptance additions

- Verify three eligible nodes, two ready replicas per web/controller role, distinct-node placement and a zero-unavailable surge. Exercise leadership release/failover without duplicate job IDs. Single gateway/auth/database components remain separate availability limits.
- Verify Scheduler is the seventh admin tab; deployment switch false prevents jobs despite saved JSON enabled true. Test preview, reason, stale version, retained drafts, controller check-in and custom schedule preservation.
- Check the eight-job order: Apps depends on Entra; Endpoint follows Binary and does not block the next core chain solely through its retained failed owner.
- Validate profile windows against accepted coverage; no historical availability or replay is inferred. Test bounded Endpoint rollback/resume and Identity count reconciliation with intended providers.
- Check Group Activity SID matching, unmatched rows, owner Unknown states and distinction between configured group assignments, app-wide sign-ins and directory-query references.
- Verify cancellation rejects active/launching/partially publishing work and retains accepted history; test the real MCP client's authorized and denied tool sets.

These remain recipient/live acceptance checks. See VALIDATION.md for the narrower local evidence.
