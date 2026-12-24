# Identity and permission map

> **Package v3 — December 17, 2026:** Source 3bcb999, migrations through 0087, Scheduler administration, collection-window controls, guarded cancellation, Group Activity reporting and coordinated two-replica web/controller availability. Database edition remains recipient-v1. See [VALIDATION.md](VALIDATION.md). **Not deployed.**

| Identity | Trust | Access |
|---|---|---|
| AKS control-plane managed identity | Azure platform | Network Contributor on new VNet/public IP; Managed Identity Operator on kubelet identity |
| Kubelet managed identity | AKS | AcrPull on the new registry |
| Runtime vault managed identity | AKS OIDC; web, controller, gateway and OAuth service accounts | Secrets User on runtime vault |
| Bootstrap vault managed identity | AKS OIDC; collector-bootstrap service account | Secrets User on bootstrap vault only |
| Collector app registration | AKS OIDC; existing collector worker service account | Reviewed Graph/API application role assignments |
| Browser-directory app registration | AKS OIDC; collector-resolver service account | Graph User.Read.All and GroupMember.Read.All |
| Browser registration | Authorization code + PKCE, single-tenant OIDC | Browser app roles assigned to three recipient security groups |
| MCP resource registration | Native bearer tokens validated by the existing app | Admin-consented delegated mcp.read scope; existing application policy still controls access |
| Named MCP clients | Exact recipient-supplied redirects | Delegated mcp.read consent; confidential clients get separate credentials when initialized |

The collector and group resolver federate directly into application registrations. They do not use a managed identity as an undocumented bridge to an app. Runtime components share one platform vault-reader trust boundary; they are not isolated from each other's runtime-vault secrets. The database administrator password lives in the separate bootstrap vault.

PostgreSQL uses the existing password-based SQLx contract over verified TLS. Managed identity protects vault retrieval; it is not represented as PostgreSQL token authentication. SQL bootstrap owns the protected edition marker, and the runtime login owns its application migrations.

## Collection profiles

The exact machine-readable list is [permission-profiles.json](config/permission-profiles.json). Entra's base profile supplies accepted users and group information. M365 reports use Reports.Read.All and Organization.Read.All; this deployment does not silently add Sites.Read.All or broad Teams scopes. Device scenarios include the source's Graph and Defender permissions. The resolver separately gets only the two directory-read permissions needed for browser policy evaluation.

`cloud_apps`, `exchange_authority` and `entra_authority_explicit_write_permission` are opt-in. The last explicitly grants a write-capable Graph permission used by the current authority-read endpoint; do not confuse a read use case with a read-only grant.

The optional Exchange.ManageAsApp grant alone does not provide Exchange RBAC. Before enabling the Exchange authority collector, a recipient Exchange administrator must establish the supported read-only Exchange application authorization, verify the organization domain and test the exact commands. This package does not silently grant an Exchange administrator role. Optional Jamf/Jira credentials remain configured through their existing management surfaces. The separately applied provider-secret-access.bicep module grants the worker app read access to one existing provider secret; no broad worker vault access is automatic.

## Browser and MCP boundaries

For the standalone integration instructions, see [MCP setup — Analytics API](MCP-Setup-Analytics-API.md). The MCP resource now requests SecurityGroup claims and the renderer sets all three `MCP_*_GROUP_ID` mappings from Entra outputs. Token issuance and actual membership still need recipient acceptance. Browser roles and browser group resolution do not automatically configure native MCP roles.

The gateway sends browser cookies to OAuth2 Proxy through the resolver, which then reads the signed-in user's transitive group membership from Graph. Incoming identity headers are replaced with authenticated results. A directory failure denies the request instead of treating it as a successful empty group list. Membership is cached for 30 seconds; browser role tokens can last up to the one-hour session. Group IDs are always used; only ASCII display names safe for HTTP headers are forwarded. Prefer group IDs for stable policies.

Entra group-based app assignments require direct membership as supported by Entra; do not assume nested membership grants the browser app role. The separate transitive lookup supplies the application's fine-grained policy groups after successful sign-in.

Only the gateway has a public Service. Network policies restrict HTTP backend access to gateway/resolver paths. MCP at `/mcp` and its protected-resource metadata endpoint bypass browser-cookie authentication and keep native bearer validation. The app starts with MCP disabled; accepted user data, permissions and client access still require an administrator's explicit configuration.

The Graph deployment applies requested grants but is not a cleanup engine. Removing a profile, member or client from JSON does not promise revocation or deletion of an existing directory object. Review and execute any removal explicitly.


## V3 reporting and administration gates

The reviewed nine-role Entra profile already includes Group.Read.All, GroupMember.Read.All, Application.Read.All and AuditLog.Read.All. The relationship and directory-audit additions do not add consent silently. Owner display names remain limited to what the provider returns with effective permissions. Group Activity additionally checks insights.read, evidence.read, collection.read and ad.read in the root workspace; these application features are distinct from Graph application roles.

Scheduler editing requires root administrator plus permissions.manage. Source-window/relationship edits still require explicit Collector Editor. Cancelling an inactive job requires root administrator plus collection.write. None of these are granted by successful MCP consent alone.
