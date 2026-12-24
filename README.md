<<<<<<< HEAD
# Collector recipient deployment package

> **Package v3 — December 17, 2026:** Source 3bcb999, migrations through 0087, Scheduler administration, collection-window controls, guarded cancellation, Group Activity reporting and coordinated two-replica web/controller availability. Database edition remains recipient-v1. See [VALIDATION.md](VALIDATION.md). **Not deployed.**

Updated December 17, 2026 · Package v3 · Edition `recipient-v1` · **Not deployed**

This package brings the existing Collector and Administration management interface into a separate Azure tenant. It contains the application source, Azure Bicep, Entra Bicep, browser gateway, Kubernetes renderer, database bootstrap, build scripts and verification tests. It preserves the full application and its existing navigation rather than replacing it with a deployment wizard.

The source is pinned to `3bcb99904730ffc410b5954ddd6d01c308db07fc`. The recipient edition deliberately has a separate database migration lineage. **Use a new database; never point this package at the original installation.**

## Included scope

| Area | Included implementation |
|---|---|
| Collector | Collection, Changes, Sources, Dependency map, Setup & imports; existing controller APIs and job launcher |
| Administration | Permission Manager, Request Activity, API Contracts, Tenant Workspaces, MCP Access, Database, Scheduler; existing APIs and authorization |
| Browser | TLS nginx gateway, single-tenant OAuth2 Proxy sign-in, application roles, authenticated group resolver, separate native MCP bearer route |
| Azure | AKS, ACR, private PostgreSQL, three AKS nodes by default, VNet/subnets/DNS, public gateway IP, two Key Vaults with private endpoints, CSI storage integration |
| Identity | Browser, collector-worker, browser-directory resolver and MCP resource registrations; optional named MCP client registrations; enterprise applications, access groups, role assignments, consent and workload federation |
| Managed identities | AKS control plane, kubelet, runtime vault reader and isolated database bootstrap reader |
| Database | Recipient edition marker, runtime login/schema permissions, all 87 migrations, explicit migration gate, no original organization seed records |
| Packaging | 388 hashed application files, repeatable source preparation, local container build helper, reviewed permission profiles and deterministic manifests |

Azure Files CSI provisions the backing file storage when the two persistent claims are applied. The application keeps its existing fixed namespace and worker resource names; use one instance per dedicated cluster.

## Start here — local only

For the December 17 source review, start with [Current architecture and MCP capabilities](CURRENT-ARCHITECTURE-AND-MCP.md) and [v3 release notes](RELEASE-NOTES-v3.md). They record the shipped architecture and remaining recipient acceptance checks.

For the Analytics API handoff, use [MCP setup — Analytics API](MCP-Setup-Analytics-API.md). It separates the registration, token, client and access-policy setup, including the native MCP group-claim/role mapping now emitted by Entra Bicep and the renderer.

PowerShell 7, Python 3.11+, Bicep CLI with Microsoft Graph extension support, and Docker with Linux containers are required for local validation/build. Run from this directory:

```powershell
./scripts/Invoke-Deployment.ps1
python scripts/verify_source.py --source application
./tests/Test-DeploymentGuards.ps1
python scripts/render.py --config config/example.json --output build/example --example
./scripts/Build-RecipientImage.ps1
```

The default entry point compiles templates and runs package tests. The image helper builds locally. Neither pushes an image nor deploys resources. Initial Bicep compilation may download its public Graph extension; Docker builds download public dependencies.

The example config deliberately cannot pass deployment validation. The generated example JSON is for review only.

For a future installation, follow [DEPLOYMENT.md](DEPLOYMENT.md). Review [IDENTITY-AND-PERMISSIONS.md](IDENTITY-AND-PERMISSIONS.md), [SOURCE-EDITION.md](SOURCE-EDITION.md), and [VALIDATION.md](VALIDATION.md) first. The manifest and image are inputs to deployment, not proof of live Azure acceptance.

## Boundaries

- No live Azure/Entra changes, image pushes, collector runs or production changes were made while building this package.
- Automatic nightly collection stays disabled. Existing on-demand scenarios, source ownership, prerequisite waits, checkpoints and explicit recovery remain in the application.
- Root `DSUS` remains an internal compatibility code. Its display name is configurable; organization-specific root custom attributes are disabled in this build.
- New workspaces and optional Jamf/Jira/Exchange integrations still require their own recipient configuration. Retaining every tab does not invent credentials, licenses or accepted source data.
- MCP starts disabled in application policy. Real client redirects, recipient users, accepted Entra evidence and feature access must be verified before activation.
- Bicep installs infrastructure; it does not establish production readiness, prove a restore, configure every third-party integration or deploy a new browser-based Azure wizard.


## Connector-engine collateral

[Exploded engine illustration](collateral/EUX-5334-engine-exploded.png) and [presenter notes](collateral/README.md) are included in this package. The original image is preserved; its draft-PR banner is historical artwork, not this package's deployment status.

## Collector and reporting optimization update

Read [OPTIMIZATIONS-AND-REPORTING.md](OPTIMIZATIONS-AND-REPORTING.md) for the versioned scheduler, gap-filling windows, bounded Endpoint cutover, identity proof retries, frozen Graph relationships and Group Activity evidence rules. Config schemaVersion 3 requires nodeCount (minimum 3); two replicas per web/controller role use strict node separation, rolling updates and disruption budgets. Gateway, OAuth and resolver remain single replicas; this is not end-to-end HA.

The existing administration experience now has seven tabs including Scheduler, for twelve management tabs in total. Both deployment and saved scheduler switches must permit execution; the package keeps NIGHTLY_COLLECTION_ENABLED=false.
=======
# asset-intelligence
>>>>>>> 8f86e44fe51690a8226008ca372c5c050a884b96a98972096c62040f814dfbfa
