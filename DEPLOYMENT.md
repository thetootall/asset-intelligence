# Future deployment runbook

> **Package v3 — December 17, 2026:** Source 3bcb999, migrations through 0087, Scheduler administration, collection-window controls, guarded cancellation, Group Activity reporting and coordinated two-replica web/controller availability. Database edition remains recipient-v1. See [VALIDATION.md](VALIDATION.md). **Not deployed.**

**This runbook has not been executed against Azure.** Commands marked apply or push are future operator actions. The package is a fresh recipient installation, not an upgrade or migration tool for the original deployment.

## 1. Prepare recipient inputs

Start by choosing your names:

```powershell
./scripts/Invoke-Deployment.ps1 -Stage Configure
```

This asks the questions below, checks each answer, shows the resulting names and saves `config/recipient.local.json`. It makes no Azure or Entra calls.

| Question | Config field | Where it appears |
|---|---|---|
| Organization name | `rootDisplayName` | The organization's name in the application |
| Application name | `applicationName` | Display names of Entra apps and groups, and the MCP consent prompt |
| Prefix | `prefix` | Azure resource names and permanent Entra identifiers |
| Azure region | `location` | Location of every resource |
| Resource group | `resourceGroup` | The dedicated group created for this installation |
| Public hostname | `hostname` | Web address, sign-in redirect and MCP address |
| Individual resource names (optional) | `resourceNames` | Virtual network, public IP, AKS, registry, PostgreSQL and both Key Vaults |

Leave `resourceNames` empty to use names built from the prefix. Choose carefully: changing the prefix or a resource name after deployment creates new resources and does not rename existing ones. `Configure` refuses to run on a config that already holds deployment outputs. Registry, PostgreSQL and Key Vault names must be unique across Azure; `Configure` checks their format but not their availability.

The database, Kubernetes namespace and workload names are fixed because the application depends on them. The logo and page titles inside the web interface are also not configurable.

The Azure stage rejects the sample names and prints the chosen names before it applies anything. To review them at any time, run `python scripts/configure.py --config config/recipient.local.json --show`.

Then edit the saved file. Keep passwords, private keys and tokens out of JSON and Git. Set the actual subscription, tenant, supported AKS version, operator public IPv4 CIDRs, owner user object IDs, AKS administrator group IDs and initial application administrator user IDs. Owners are user IDs: the Azure module assigns them Secrets Officer access to both vaults. Keep at least one recipient administrator.

Use a hostname under a domain verified in Entra. Obtain its valid TLS certificate and matching PEM private key. DNS and certificate issuance remain operator inputs. This edition assumes commercial Azure, a dedicated resource group and cluster, and nonoverlapping address ranges: VNet `10.90.0.0/16`, nodes `10.90.0.0/20`, database `10.90.16.0/24`, private endpoints `10.90.17.0/24`, pods `10.244.0.0/16`, services `10.2.0.0/16`. Review and edit the network modules before use if these overlap.

The defaults are three D4ds_v5 AKS nodes and a PostgreSQL 16 D2ds_v5 server with 128 GiB storage, 14-day local backup retention and no HA. Review regional availability, quota and cost before applying. No runtime version is silently selected for AKS.

The operator needs Azure resource deployment and role-assignment authority for the new resource group, plus separate Entra authority to create apps/groups, assign application roles and grant the selected application permissions. Use an appropriately elevated Entra administrator for the Entra stage; Azure subscription ownership alone cannot grant Graph admin consent. Entra licensing and API licenses must support the selected services and group-based application assignments.

Select collection profiles. `entra` is mandatory; `m365` and `devices` are the default additions. Optional profiles are explicit. For MCP, set each real client as:
```json
{"name":"approved-client","kind":"public","redirectUris":["http://localhost:8765/callback"]}
```
Use the client's documented exact redirect, not this example. Use `kind: "web"` only for a confidential client capable of protecting a client credential. Empty `mcpClients` creates no invented client registrations.

## 2. Validate and build locally

```powershell
./scripts/Invoke-Deployment.ps1
./scripts/Build-RecipientImage.ps1 -Tag collector-recipient:recipient-v3
```

The bundled application is verified against `recipient-build.json`. Alternatively, use `-Repository <clean-pinned-checkout> -Destination <new-directory>` to reproduce it from the source lock. This does not edit the checkout. Never substitute the original production image: this database edition requires the recipient build.

## 3. Create the Azure foundation — future apply

Authenticate deliberately to the recipient tenant and select the recipient subscription. Supply two strong, stable passwords through your password manager into `SAM_DB_ADMIN_PASSWORD` and `SAM_DB_RUNTIME_PASSWORD`. Do not print or place their values in shell history. Preserve the same values on reruns; initialization does not rotate the SQL login.

```powershell
./scripts/Invoke-Deployment.ps1 -Stage Azure -Config config/recipient.local.json -Apply
```

The wrapper checks tenant/subscription and refuses an existing resource group without the `edition=recipient-v1` tag. It uses a temporary secure-parameter file and deletes that exact file in a finally block. The foundation creates resource identities, private data services and AKS federation. Secret-bearing parameters are never deployment outputs.

Merge `build/azure-outputs.json` into `runtime` in the recipient config. Do not guess generated hostnames or identity IDs. Wait for RBAC and private DNS propagation before proceeding.

## 4. Review permissions and create Entra resources — future apply

The standalone [MCP setup handoff for Analytics API](MCP-Setup-Analytics-API.md) covers MCP resource/client registration, native token configuration, the included group-claim/role mapping, activation and acceptance. The Entra stage below remains a combined identity deployment, not an MCP-only installer.

The resolver performs read-only Graph lookups in the selected directory. It resolves named, enabled application permissions to their actual IDs and fails if an API service principal or required role is absent.

```powershell
python scripts/resolve_permissions.py --config config/recipient.local.json --read-directory --output build/permissions.local.json
# Review every API and role in permissions.local.json before the next command.
./scripts/Invoke-Deployment.ps1 -Stage Entra -Config config/recipient.local.json -Permissions build/permissions.local.json -Apply
```

This stage **grants** the reviewed application permissions, browser role assignments and named MCP delegated consent; it does more than list requested permissions. Microsoft Graph Bicep has no ARM what-if preview. Compilation is only structural validation. Snapshot fixtures are barred from the apply stage.

Merge `build/entra-outputs.json → identities.value` into `identities`, including `mcpAdminGroupId`, `mcpEditorGroupId` and `mcpViewerGroupId`. The MCP resource requests SecurityGroup claims; the renderer maps those IDs to collector.admin/editor/viewer. Preserve `accessGroups.value` and `clientRegistrations.value` as recipient deployment evidence. Adding members on a rerun is not a revocation workflow; explicitly review membership and consent removals separately.

## 5. Initialize credentials and TLS — future apply

```powershell
./scripts/Initialize-RuntimeSecrets.ps1 -Config config/recipient.local.json -CertificatePem <certificate.pem> -PrivateKeyPem <private-key.pem> -EntraOutputs build/entra-outputs.json -Apply
```

The helper verifies the active tenant/subscription and application identities. It stores a newly created browser credential directly in the recipient runtime vault, generates a cookie secret, and saves TLS files. Configured confidential MCP clients receive separate credentials named `mcp-client-<name>` in the vault. Public clients receive no secret. Credentials last six months; schedule their review/rotation within your own operations process. The helper never prints credential values, preserves existing secrets and attempts to remove a newly created app credential if vault persistence fails.

A partial TLS pair stops initialization. Existing pairs are preserved; this is not a certificate rotation tool. The certificate's primary DNS name must match the hostname exactly. Copy confidential client credentials to the approved client's secret store using your secure credential process, never presentation notes or the recipient config.

Point the public hostname at `runtime.publicIp`. The operator's public IP must be within the configured vault and AKS API allowlists. Vault private endpoints serve workloads inside the VNet.

## 6. Publish the reviewed image and pin dependencies — future push

Tag and push the locally built recipient image to the newly created ACR only when authorized. This package never pushes automatically. The operator must have ACR push access. Set both `webImage` and `collectorImage` initially to the resulting `<registry>/collector-recipient@sha256:<digest>`.

Pin every supporting image under `images` to its reviewed repository digest, including nginx, OAuth2 Proxy, PostgreSQL and Python. Pull/mirror those dependencies through your normal image review process. The renderer rejects tag-only supporting images for a real installation. `webImage` supplies the web and migration Job; `collectorImage` supplies the controller Deployment and its `DELTA_JOB_IMAGE` for collection and Jamf validation workers. Both must initially use the reviewed v3 recipient build. Later independent pins require explicit schema/recipe compatibility validation; a separate field is not proof that arbitrary older workers are compatible. Existing Jobs keep their recorded image.

## 7. Apply the runtime — future apply

Obtain a dedicated recipient kubeconfig with `az aks get-credentials --resource-group <rg> --name <aks> --file <new-recipient-file>` and use kubelogin as required by your Entra setup. Verify its server certificate and endpoint against the created AKS resource. Never rely on an implicit current context.

```powershell
./scripts/Invoke-Deployment.ps1 -Stage Runtime -Config config/recipient.local.json -Kubeconfig <recipient-kubeconfig> -Context <recipient-context> -Apply
```

The script checks the kubeconfig cluster name against the Azure output. It applies four phases in order:

1. Namespace, workload service accounts, CSI secret mappings, storage claims, RBAC, configuration and network policies.
2. Bootstrap Job using only the bootstrap identity: rejects unmarked application databases, creates the runtime SQL role and edition marker, and checks the runtime password.
3. Recipient image `migrate` Job: waits for all migrations to succeed.
4. Web, controller, OAuth2 Proxy, group resolver and TLS gateway: waits for rollout.

Jobs use hashes of their inputs in their names. Identical reruns reuse completion; changed inputs get new Jobs. Failed Jobs remain evidence and are not automatically deleted/retried. After diagnosing a failure, explicitly review the exact failed Job and any partial data before authorizing a retry. Nothing prunes PVCs or deletes older jobs.

HTTP startup also rechecks the migration ledger in the existing application. The explicit migration Job is the installation gate, not a claim that HTTP processes never call migration code.

## 8. Accept the recipient installation

Use [ACCEPTANCE.md](ACCEPTANCE.md). Validate browser sign-in, all 12 tabs, group policies and direct-backend denial before starting collection. Explicitly select and preview the first Entra collection; confirm accepted recipient users and provenance before testing MCP. Consent alone does not populate data or enable application access.

No nightly schedule or collection is started by deployment. Keep automatic scheduling disabled until the recipient accepts the source's existing DSUS/Chicago scheduling assumptions or develops an explicit schedule adaptation.

## Repeatability, rotation and recovery

Reapply only the same recipient edition and intended config. Preserve passwords, prefix, hostname, tenant and resource ownership. Changing identity scopes, hostname, secrets or source revision is an operational change, not an ordinary rerun. CSI file rotation does not refresh environment variables in already-running pods; credential rotation requires coordinated application secret changes and rollout. Maintain backups and test restore before production use.

Keep source commit, manifest, actual image digests, reviewed permission IDs, nonsecret outputs, migration version and acceptance results with the release record. A digest change can run forward migrations; rolling an image back does not undo schema or data changes. The fixed source lock must be re-reviewed and rebuilt for future application revisions.


## Optional provider secret access — future apply

For Jamf or Jira, create the API client and credential in your own approved secret store. Configure only a Key Vault name and secret name through the existing interface. The worker app, rather than the web runtime managed identity, retrieves those provider credentials. No secret is included in the package or JSON profiles.

`bicep/provider-secret-access.bicep` grants **Key Vault Secrets User on one existing secret** to `identities.collectorServicePrincipalId`. It creates neither a vault nor a credential. After independently verifying the target subscription, resource group, RBAC-enabled vault and worker principal, a later authorized operator can apply it once per provider secret:

```powershell
az deployment group create --subscription <recipient-subscription> --resource-group <provider-vault-rg> --template-file bicep/provider-secret-access.bicep --parameters vaultName=<vault> secretName=<secret> collectorServicePrincipalId=<worker-enterprise-app-object-id>
```

Keep secrets out of the bootstrap vault. The worker also needs network/DNS connectivity to the provider vault and provider HTTPS origin. Configure private DNS/VNet access or the vault's approved network path separately. Verify Jamf readiness with the fixed asynchronous check before collection; a queued check is not a successful result. No optional grant or check is applied automatically.

## Convert a v1 or v2 package configuration

Start from the v3 example. Set schemaVersion to 3, set nodeCount to at least 3, update sourceCommit to the lock, replace the old image property with webImage and collectorImage, and merge the three MCP group IDs from the new Entra outputs. Build a recipient-v3 image and use its digest for both pins initially. Do not copy the original production image digest. Keep the recipient-v1 database edition marker: package version 3 does not rename the database lineage. Existing databases require backup, restore rehearsal and forward-migration acceptance; this package is not approval to upgrade a running installation.

Enable Collector Editor explicitly in Permission Manager for intended users or groups. It is not inherited from the three Entra access roles. Preview a profile, inspect the returned version, save, and verify stale changes return 409. New jobs freeze that profile; saving settings never queues collection.

## Availability and coordinated refresh

V3 renders two web and two collection-service replicas with RollingUpdate (maxUnavailable 0, maxSurge 1), required same-role node anti-affinity and minAvailable 1 disruption budgets. The foundation defaults to three eligible nodes. Review the added node cost and capacity before applying. With only two eligible nodes, the surge waits; a PodDisruptionBudget does not create capacity. Gateway, OAuth, group resolver and the database retain their existing single-instance configuration.

Deploy migrations through 0087, web and collector/worker pins as one reviewed release. Fresh installs use the v3 recipient digest in both fields. For an existing recipient installation, first inventory active/failed owners, back up and rehearse the migration. Arrange a controlled window for workers to finish; do not delete claims, staging or accepted data. Existing Jobs keep their original image/configuration, so mixed-version worker compatibility must be accepted separately. Resume only the intended owning runs through the supported interface after rollout.

The controller's root/tenant reconciliation uses transaction-scoped PostgreSQL advisory leadership. Local exclusion/release fixtures do not prove AKS placement or failover. Check two ready replicas per role on distinct nodes, scheduler heartbeat, unique queued job IDs and newly launched worker image before enabling schedules.

## Scheduler and reporting setup

Administrator → Scheduler requires root/DSUS administrator plus permissions.manage. GET /api/scheduler imports the bundled eight-job JSON if needed. Preview/save require a current version and reason, and wait until an updated collector reports its deployment state. The application reports the controller's switch; changing the web process alone does not enable scheduling. The recipient package keeps the deployment switch false. Review provider setup and the Chicago daily defaults before a later deliberate enablement.

Use the bundled Group Activity dashboard through the existing Insights dashboard editor. It requires accepted Entra/assignment/activity/Identity query/Classic AD evidence and insights.read, evidence.read, collection.read and ad.read. It is a root-workspace report because Classic AD is root-only. An empty response in a fresh tenant is expected; it is not evidence that groups are unused. See OPTIMIZATIONS-AND-REPORTING.md for the joins and interpretation rules.
