# Asset Intelligence

Asset Intelligence collects Microsoft 365, Entra ID, Defender and device-management data into PostgreSQL, keeps the history, and serves it through a web interface, reports and an MCP endpoint that AI assistants can query.

This repository is a deployment package for installing it in your own Azure tenant. It holds the application source, Azure and Entra Bicep templates, a Kubernetes renderer, database bootstrap, build scripts and local tests. It also holds the slides from the *From Portals to Powertools* session at the MN M365 Fall Workshop Day 2026.

> **Status: package v3 (December 17, 2026), tested locally only.** It has not been deployed to Azure or tested against a live tenant. Read [VALIDATION.md](VALIDATION.md) for what was and was not tested.

Some documents and scripts call the application "the Collector" or `software-asset-manager`. Those names all refer to this project.

## Presentations

| Deck | About |
|---|---|
| [From Portals to Powertools workshop](_docs/MN365-Portals-to-Powertools-Workshop-v2.pptx) | Accelerating Microsoft 365 administration with AI, Microsoft Graph, PowerShell and GitOps |
| [Collector platform end to end](_docs/Collector-Platform-End-to-End.pptx) | Companion deck for the platform in this repository |

Both files are protected with a Microsoft Purview sensitivity label. Download them and open them in PowerPoint, signed in with an account that has been granted access. GitHub and other viewers cannot preview them.

## What it does

- **Collects** from Microsoft Graph, Defender and Exchange, with optional Jamf and Jira connectors. Interrupted jobs resume from saved checkpoints.
- **Keeps history.** Accepted data is stored with its source, collection window and coverage, so a gap is reported as a gap and not as zero.
- **Reports** on Microsoft 365 adoption, identity activity, group activity, devices and source dependencies.
- **Controls access** with Entra sign-in, application roles and per-feature permissions.
- **Serves AI clients** through a native MCP endpoint that uses the signed-in user's permissions. It is disabled until an administrator enables it.

## How it fits together

| Component | Role |
|---|---|
| Web and API service | Browser interface, reports, MCP endpoint and permission checks |
| Collection service | Schedules work and launches collection jobs |
| Worker jobs | Read from each provider, validate the results and publish them |
| PostgreSQL | Stores collected data, history, job state, permissions and audit records |
| Azure platform | AKS, Container Registry, private networking and two Key Vaults |
| Browser gateway | nginx with TLS, plus OAuth2 Proxy for Entra sign-in |

The application is written in Rust with a plain HTML and JavaScript front end. See [current architecture and MCP capabilities](CURRENT-ARCHITECTURE-AND-MCP.md) for details.

## Repository layout

| Path | Contents |
|---|---|
| `application/` | Application source, web interface, 87 database migrations and Dockerfile |
| `bicep/` | Azure infrastructure and Entra app registrations |
| `kubernetes/`, `gateway/` | Gateway configuration and the group resolver |
| `bootstrap/` | First-time database setup |
| `config/` | Example configuration, permission profiles and source lock |
| `scripts/` | Build, render, verify and deploy commands |
| `tests/`, `verification/` | Package tests and recorded results |
| `collateral/` | Connector engine illustration and presenter notes |
| `_docs/` | Presentation decks |

## Try it locally

You need PowerShell 7, Python 3.11 or later, the Bicep CLI with Microsoft Graph extension support, and Docker running Linux containers. From the repository root:

```powershell
# Compile the templates and run the package tests
./scripts/Invoke-Deployment.ps1

# Confirm nothing deploys without an explicit -Apply
./tests/Test-DeploymentGuards.ps1

# Check the application source against its manifest
python scripts/verify_source.py --source application

# Render the example Kubernetes manifests, for review only
python scripts/render.py --config config/example.json --output build/example --example

# Build the container image locally
./scripts/Build-RecipientImage.ps1
```

None of these commands deploys resources or pushes an image. The example configuration is deliberately rejected for a real installation.

> **Known issue with Git clones:** `verify_source.py` currently fails with `Source manifest mismatch` on a fresh clone, and so does any step that runs it. Git normalized line endings in some files when they were committed, but the manifest records hashes of the original bytes.

## Deploy to Azure

Start by choosing your names. This asks for your organization, application name, prefix, region, resource group and hostname, then saves a local config. It deploys nothing.

```powershell
./scripts/Invoke-Deployment.ps1 -Stage Configure
```

Then follow [DEPLOYMENT.md](DEPLOYMENT.md), and complete [ACCEPTANCE.md](ACCEPTANCE.md) before turning on collection. Before you start:

- **Choose names carefully.** Changing the prefix or a resource name later creates new resources.
- **Use a new database.** This edition (`recipient-v1`) has its own migration history and cannot upgrade or share a database with another installation.
- **Check the cost.** The defaults include three AKS nodes and a PostgreSQL server.
- **Line up permissions.** You need rights to create Azure resources and role assignments, plus an Entra administrator who can grant application consent.
- **Expect to configure integrations.** Jamf, Jira and Exchange need their own credentials and licenses.
- **Collection starts off.** Nightly collection stays disabled until you enable it.
- **It is not fully highly available.** The web and collection services run two replicas each. The gateway, sign-in proxy and group resolver run one, and the default database has no standby.

## Documentation

| Document | Use it for |
|---|---|
| [Deployment runbook](DEPLOYMENT.md) | Installing in an Azure tenant |
| [Acceptance checklist](ACCEPTANCE.md) | Checks to complete after deployment |
| [Identity and permissions](IDENTITY-AND-PERMISSIONS.md) | App registrations, roles and consent |
| [Architecture and MCP capabilities](CURRENT-ARCHITECTURE-AND-MCP.md) | Components, collection behavior and MCP tools |
| [MCP setup for the Analytics API](MCP-Setup-Analytics-API.md) | Connecting an MCP client |
| [Optimizations and reporting](OPTIMIZATIONS-AND-REPORTING.md) | Scheduling, collection windows and Group Activity |
| [Source edition](SOURCE-EDITION.md) | How the bundled source was prepared |
| [Validation results](VALIDATION.md) | Local test results and their limits |
| Release notes: [v3](RELEASE-NOTES-v3.md), [v2](RELEASE-NOTES-v2.md) | Changes by version |
