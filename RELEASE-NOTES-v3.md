# Collector recipient package v3

December 17, 2026 · Source 3bcb99904730ffc410b5954ddd6d01c308db07fc · Not deployed

V3 refreshes the recipient package from the optimized collector and reporting source, 23 commits after v2. It retains the existing web interface, Entra registrations, managed identities and native MCP setup.

- Bundles 388 hashed application files and migrations through 0087, including the compiled recipe, scheduler and relationship catalogs.
- Adds Administrator → Scheduler, bringing the management interface to 12 tabs. Versioned schedules freeze each occurrence; the deployment-level collection switch remains disabled by default.
- Adds accepted-coverage collection windows, resumable Endpoint day preparation, bounded atomic window publication, Identity proof retries and safe inactive-job cancellation through MCP.
- Includes independent frozen Graph relationship snapshots and Group Activity reporting, with explicit source permissions and distinctions between configured access, app activity and directory-query references.
- Uses configuration schemaVersion 3 with a minimum/default of three eligible AKS nodes. Web and controller each have two replicas, required same-role node separation, zero-unavailable rolling updates and disruption budgets. Other single-instance components still limit overall availability.
- Corrects two recipient build gaps: the relationship JSON Docker allowlist and the missing Group Activity GET capability contract. Source-level reporting authorization remains enforced. The original repository was not edited.
- Updates deployment, identity, MCP handoff, database, collector, demo and collateral notes. The supplied engine PNG is preserved; older SVG/PPTX/Word compilations remain historical.

Package version 3 retains the recipient-v1 database edition. The initial v3 release uses the same recipient image digest for web, migration, controller and workers; mixed release compatibility is not assumed. Start from the v3 configuration example and follow [DEPLOYMENT.md](DEPLOYMENT.md). The additional minimum node can increase Azure cost.

[VALIDATION.md](VALIDATION.md) records the completed local checks and acceptance limits. [OPTIMIZATIONS-AND-REPORTING.md](OPTIMIZATIONS-AND-REPORTING.md) explains the new behavior. Previous v1/v2 ZIPs remain intact. No Azure/Entra resources, registry images or live collection were changed.

## December 30, 2026: naming decisions

`Invoke-Deployment.ps1 -Stage Configure` now asks for the organization, application, prefix, region, resource group, hostname and optional individual resource names. The Bicep templates accept these through `resourceNames` and `applicationName`. Existing configurations keep their current names. The package suite now has 26 tests, all passing; the earlier validation record lists 21. No Azure deployment was performed.
