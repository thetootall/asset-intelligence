# MCP setup handoff — Analytics API

Updated December 17, 2026 against current source `3bcb99904730ffc410b5954ddd6d01c308db07fc`. Native Entra setup remains applicable; the capability/permission update below reflects source through migration 0087. Package v3 now bundles this source and its tools; recipient-v1 remains the database edition marker. This is source review, not evidence of a live Analytics API integration.

**Outcome:** Analytics API can connect an approved MCP client to the collector using a signed-in user's Entra identity. This document also identifies the pieces to implement if Analytics API is adopting this pattern for its own MCP server. No deployment, registration, consent or client activation was performed to create this handoff.

## 1. Ownership and inputs

| Owner | Supplies / completes |
|---|---|
| Collector/platform team | Public HTTPS endpoint, deployed recipient image, native MCP configuration, gateway routes, accepted directory evidence, application access policies |
| Entra administrator | Resource/client registrations, exact redirects, delegated consent, resource-token group claims and group membership |
| Analytics API team | Client type, actual callback URI, client ID, secure credential storage where applicable, delegated sign-in flow and integration tests |
| Joint acceptance | Authorized tool discovery/call, denied-user/client tests, revocation and the requested data scope |

Record these nonsecret values before configuration:

| Value | Required entry |
|---|---|
| Directory tenant ID | `<tenant-guid>` |
| Public collector hostname | `<collector-hostname>` |
| MCP resource application/client ID | `<resource-app-guid>` |
| MCP resource application object ID / enterprise application object ID | Record separately for directory administration |
| Analytics API OAuth client application/client ID | `<analytics-client-guid>` — used in the MCP client allowlist |
| Client type and exact redirects | Confidential web client or public native client; actual supported callbacks |
| Viewer group object ID | `<mcp-viewer-group-guid>` |
| Test user's directory object ID | `<user-oid>` from this tenant |
| Confidential-client credential | Secret-store reference and expiry only; never the value |

The resource app ID, client app ID, service-principal object ID and user object ID are different identifiers. Do not substitute one for another.

## 2. Supported authentication model

The packaged endpoint requires a **delegated user access token**. Use authorization code with PKCE through a supported OAuth/MSAL implementation. Confidential clients protect their own credential; public clients have no client secret. Microsoft documents this flow and its exact redirect matching requirements in the [authorization code guidance](https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow).

An unattended client-credentials token or managed identity token alone cannot satisfy the current MCP checks: the endpoint requires a user `oid`, delegated `scp`, an approved client `azp` and accepted user evidence. If Analytics API needs an unattended service integration, that requires a separately designed application-authentication contract. If it already accepts tokens for its own API, it must acquire a downstream token for this MCP resource; forwarding its own API token will fail audience validation. An on-behalf-of integration is not configured by this package.

Browser SSO cookies do not authenticate `/mcp`. The collector worker's Graph application permissions and managed identities are separate from MCP caller authorization. Analytics API does not need those Graph collection grants merely to read accepted evidence through MCP.

## 3. Endpoint and token contract

| Setting | Value |
|---|---|
| MCP endpoint / resource URI | `https://<collector-hostname>/mcp` |
| Protected-resource metadata | `https://<collector-hostname>/.well-known/oauth-protected-resource/mcp` |
| Issuer | `https://login.microsoftonline.com/<tenant-guid>/v2.0` |
| OIDC discovery | `https://login.microsoftonline.com/<tenant-guid>/v2.0/.well-known/openid-configuration` |
| Authorization endpoint | `https://login.microsoftonline.com/<tenant-guid>/oauth2/v2.0/authorize` |
| Token endpoint | `https://login.microsoftonline.com/<tenant-guid>/oauth2/v2.0/token` |
| Requested API scope | `https://<collector-hostname>/mcp/mcp.read` |
| Expected access-token `aud` | MCP **resource application/client ID GUID** |
| Expected access-token `scp` | Contains the short value `mcp.read` |
| Expected access-token `azp` | Approved Analytics API **client application/client ID GUID** |
| User binding | Exact configured `tid` plus immutable user `oid`; mutable username claims are not authoritative |

The repeated `/mcp/mcp.read` in the full scope is intentional: application ID URI plus scope name. Send the access token as one `Authorization: Bearer <token>` header. Do not send an ID token or a Graph access token.

Metadata publishes the resource, authorization server and scope. The client must handle discovery and bearer challenges; see the [MCP authorization specification](https://modelcontextprotocol.io/specification/2025-11-25/basic/authorization). This implementation uses explicit preregistration. The package does not install a dynamic client registration service, and generic MCP-client compatibility still requires testing.

## 4. Register the resource API

In the recipient Entra tenant, create or use the intended single-tenant MCP resource registration:

1. Record its application/client ID and application object ID.
2. Set the application ID URI to `https://<collector-hostname>/mcp`, under the recipient's verified domain.
3. Set requested access-token version to 2.
4. Expose delegated scope `mcp.read`, with administrator consent.
5. Ensure its enterprise application/service principal exists.
6. Configure the group claim and runtime mapping in section 7 before accepting a client.

The package's resource name is `<prefix>-collector-mcp`. It uses a distinct collector-worker app for Graph collection. The MCP resource validates incoming tokens and needs no client secret for that validation.

## 5. Register the Analytics API client and consent

Use a separate single-tenant client registration. For a hosted server-side client, register its exact HTTPS callback as Web. For a native public client, use its supported public-client redirect. The package renderer supports `web` and `public`; it does not configure SPA redirects or cross-origin browser access.

Example config shape only:

```json
{
  "mcpClients": [
    {
      "name": "analytics-api",
      "kind": "web",
      "redirectUris": ["https://<analytics-host>/oauth/callback"]
    }
  ]
}
```

Analytics API must supply the actual callback; this example is not a declared product URL.

Add the MCP resource's delegated `mcp.read` permission and have the authorized directory administrator grant consent. The package creates the client's enterprise application and an `AllPrincipals` delegated grant. That tenant-wide consent does not bypass the collector's explicit client and user allowlists.

For a confidential client, the package's initialization helper creates a six-month credential and stores it as `mcp-client-analytics-api` in the recipient runtime vault. Analytics API must receive it through the approved secret-delivery process and store it in its own secure runtime store. Do not grant access to the whole collector vault just to retrieve one client secret. Record expiry and rotation ownership. Public clients receive no credential.

**Automation boundary:** `bicep/entra/main.bicep` currently provisions browser, collector, resolver and MCP identities together. `Invoke-Deployment.ps1 -Stage Entra` is not an MCP-only installer. The runtime-secret helper also initializes browser and TLS secrets. Coordinate those operations with the platform owner; do not run the full stage merely to add an Analytics API client. This handoff separates the instructions, not the executable Bicep modules.

## 6. Configure the MCP web service and routing

Set these variables on the existing web service running `serve`:

```text
MCP_AUTH_TENANT_ID=<tenant-guid>
MCP_RESOURCE_URL=https://<collector-hostname>/mcp
MCP_AUDIENCE=<resource-app-guid>
MCP_SCOPE=mcp.read
```

For this native Entra setup, leave `MCP_OAUTH_ISSUER` and `MCP_OAUTH_JWKS_URL` unset. They select a separate custom authorization-server mode, which is outside this handoff.

The gateway must send exact `/mcp` and protected-resource metadata requests to the web service without a browser SSO redirect. Preserve the bearer header, remove caller-supplied identity headers, and keep backends private. Browser administration remains on its existing authenticated route.

The server rejects an `Origin` header different from the MCP resource's origin. A separate-origin browser SPA cannot be assumed to work; use the intended server-side/native integration and validate its transport.

## 7. Verify MCP user groups and application roles

**Package v3 requests SecurityGroup claims on the MCP resource and emits all three `MCP_*_GROUP_ID` mappings.** Copy identities.value from the Entra outputs into the recipient config, including mcpAdminGroupId, mcpEditorGroupId and mcpViewerGroupId. Verify the issued token before declaring native Entra MCP ready. Browser application roles and the browser group resolver do not automatically carry over to native MCP tokens.

For the initial reader integration:

1. Configure the **MCP resource registration** to include security-group IDs in access tokens, for example through its group-claims configuration (`groupMembershipClaims: "SecurityGroup"`). See Microsoft's [application manifest reference](https://learn.microsoft.com/entra/identity-platform/reference-microsoft-graph-app-manifest).
2. Place the approved test user in the intended reader group.
3. Add this mapping to the web service's reviewed deployment configuration:

```text
MCP_VIEWER_GROUP_ID=<mcp-viewer-group-guid>
VIEWER_GROUP=collector.viewer
```

4. Confirm the resource access token actually contains that GUID in its `groups` array.
5. Verify the user receives only the intended feature permissions.

The packaged web environment sets both `VIEWER_GROUP=collector.viewer` and `MCP_VIEWER_GROUP_ID` from the Entra output, and the resource requests the group claim. Optional editor/admin mappings use `MCP_EDITOR_GROUP_ID` / `MCP_ADMIN_GROUP_ID` with the corresponding application role names. Do not grant administrator access just to make discovery succeed.

The native MCP path reads token group IDs; it does not call the browser's Graph group resolver. Group-overage tokens lacking the required group IDs need an explicit supported resolution design or a validated claim configuration; Microsoft describes this behavior in its [access-token claims reference](https://learn.microsoft.com/en-us/entra/identity-platform/access-token-claims-reference). An explicit feature policy alone does not replace the initial application-role identity check.

## 8. Load directory evidence and activate application policy

After the registrations exist, the platform administrator must collect and accept:

- **Users:** a Complete users source with one enabled user matching the configured tenant and immutable `oid`, with a nonempty UPN.
- **Enterprise applications:** accepted enterprise/Resources evidence for the directory's applications, used by the MCP Access application's picker. The current picker expects collection contract version 2. Refresh this evidence after creating a new client.

In the existing management interface, enter the root workspace (internally `DSUS`) and open **Administrator → MCP Access**:

1. Verify the displayed issuer, resource, audience and scope.
2. Select the Analytics API OAuth client using its **application/client ID**.
3. Enable the specific recipient user using the directory picker.
4. Review maximum token lifetime. The application accepts a configured bound of 300–5400 seconds; it checks both token age and `exp - iat`. A fresh token with a longer lifetime than policy will still fail.
5. Enable the MCP service with a recorded reason and current policy version.
6. Obtain a fresh token after enabling or revoking access; policy cutoffs can reject tokens issued before the change.
7. Use **Permission Manager** to assign the intended business capabilities and verify the effective policy.

MCP service enablement, client allowlisting, user enablement, group-role identity and business permissions are separate checks. Target workspaces also require the relevant workspace membership.

The scope name `mcp.read` does **not** make every exposed tool read-only. This source can expose permitted business write tools, including report/dashboard saves. For an analytics reader, review effective permissions and the actual `tools/list` result, and verify write tools are unavailable. The authorized adapter catalog includes collection queue/resume and now source/profile/Jamf configuration tools. Queue/resume still require collection.write plus administrator role; source editing requires an explicit Collector Editor grant. Do not use older static server descriptions to infer that all control operations are absent.

## Current capability update — December 11

V2 added 21 named MCP tools, retained in v3: seven M365 archive/adoption reads, two Defender identity reports, five Jamf configuration/validation/evidence tools, and seven source-definition/profile/scope tools. The complete [tool-family matrix](CURRENT-ARCHITECTURE-AND-MCP.md) records names and gates. Native token/client/user checks remain in place; neither a scope named mcp.read nor successful consent limits the caller to reporting.

For Analytics API:
- Discover the actual tools/schemas after the appropriate web and collector release. Do not hardcode a catalog from the older recipient image.
- M365 reports require insights.read + evidence.read; identity reports require insights.read + collection.read; Jamf device reads require evidence.read.
- Collector Editor explicitly grants collection.read + collection.sources.edit. Administrator, Editor and Viewer do not inherit it. Root profile/scope tools and workspace-scoped Jamf setup have different boundaries.
- Preview source JSON, retain revisions, and handle 409 conflicts by refreshing/reviewing. Saving configuration does not execute collection. Newly queued jobs freeze profiles/recipes; resume and follow-ups preserve them.
- validate_jamf queues a credential-enabled setup worker. Poll jamf_configuration.connection.check for its ID/version/result; a queued response is not validation success.
- Existing queue_collection_job/resume_collection_job are separate administrator execution capabilities. After an uncertain queue response, inspect jobs before retrying.
- Explicit per-job M365 periods override that run. Without an override, current code uses the saved scope, including nightly jobs; the initial default is D7.
- Named feature-role and additive user grants now preserve their contribution/precedence. Keep reporting permissions narrow and verify both advertised tools and handler denials.

The package now implements the group-claim/MCP role-ID wiring described in section 7. Local template and rendering validation does not prove live Entra token issuance, group-overage behavior or Analytics API acceptance. No identity assignment has been applied.

## 9. Verify discovery and a read-only call

Run these checks against the intended future deployment. None were run against a live tenant for this handoff.

1. GET the protected-resource metadata URL: expect JSON with the exact resource, issuer and full scope.
2. POST to `/mcp` without a token: expect a 401 bearer challenge with `resource_metadata`, not an HTML sign-in page.
3. Sign in through the approved client and obtain the resource access token.
4. POST JSON-RPC `initialize`, then `notifications/initialized`, then `tools/list`.
5. Call one returned read-only tool using its returned input schema. If present, `platform_contracts` with empty arguments is a useful contract check.
6. Verify the expected data coverage and permissions; an empty source is not proof of a successful collection.

Example initial request:

```http
POST /mcp HTTP/1.1
Host: <collector-hostname>
Authorization: Bearer <access-token>
Content-Type: application/json
Accept: application/json, text/event-stream

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"analytics-api","version":"1.0"}}}
```

Subsequent requests carry the negotiated `MCP-Protocol-Version` header. This pinned implementation accepts 2025-11-25, 2025-06-18 and 2025-03-26. It responds to POST JSON-RPC; an authenticated GET returning 405 is expected and is not a failed OAuth test.

```json
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"platform_contracts","arguments":{}}}
```

Send these as separate requests. Inspect both HTTP status and JSON-RPC/tool error content.

## 10. Acceptance and troubleshooting

| Check / symptom | Expected result or investigation |
|---|---|
| Valid approved user/client | Initialize, tool discovery and approved read call succeed |
| Wrong tenant, audience, scope, expired token or app-only token | Denied |
| Enabled user missing from Complete accepted Users evidence | Denied; refresh and verify collector provenance |
| Valid token, unapproved client or disabled user | 403 |
| Valid token/policies, no mapped application role | 403; inspect group claim and MCP group-ID mapping |
| Disabled service | 503 after authentication/evidence checks |
| Fresh token rejected | Check `exp - iat`, policy maximum and revocation cutoff |
| Browser HTML or OAuth redirect from /mcp | Incorrect gateway routing |
| OAuth client missing in the picker | Refresh accepted enterprise evidence; distinguish app ID from object ID |
| Write capability unexpectedly visible | Review role and feature policies before acceptance |
| Revoked user/client | Subsequent requests denied; obtain fresh authorization only after approval |
| Discovery succeeds but call fails | Inspect tool permission, arguments, workspace membership and source coverage |

Record client/version, tested endpoint, nonsecret IDs, negotiated protocol, selected tool, result, time and `x-mcp-request-id`. Never attach tokens, authorization codes, client secrets or raw personal data. Sign-in alone is not integration acceptance.

## 11. If Analytics API is hosting its own MCP server

Reuse the separation of resource registration, client registration, delegated consent, native bearer routing and application authorization. Use Analytics API's own hostname/resource app ID and define its own supported scopes and tools.

The collector's `MCP_*` variables, accepted-user SQL checks, policy tables, `/api/mcp/*` administration and role mapping are implementation details of this binary. Copying the app registrations does not implement these controls in a different API. Analytics API must implement and test equivalent identity binding, user/client policy, permissions, audit, revocation, metadata and protocol handlers. Treat unattended service access, custom authorization brokers and cross-origin browser clients as separate integration designs.

## Implementation references

The collector links below identify the December 17 source pinned by the v3 package build lock:

- [Token validation, metadata, RPC and tool dispatch](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/src/mcp.rs).
- [MCP service/client/user policy and accepted-directory selection](https://github.com/datasite-it/app-catalog/blob/3bcb99904730ffc410b5954ddd6d01c308db07fc/software-asset-manager/src/mcp_admin.rs).
- Package files: `bicep/entra/main.bicep`, `bicep/entra/client.bicep`, `scripts/render.py`, `scripts/Initialize-RuntimeSecrets.ps1`, `kubernetes/nginx.conf.template`.
- Package acceptance is still pending for a real Azure tenant. The earlier local image, database and API checks did not verify actual Entra token issuance, native MCP group-role wiring or Analytics API interoperability.


## December 17 collector and reporting update

V3 includes one additional named MCP tool, cancel_collection_job. It requires primary/root workspace, administrator role, collection.write, exact run UUID and a one-line reason of 1–400 characters. Only inactive Queued/Failed jobs can be cancelled. Active/launching workers or incomplete publication return a conflict. The cancellation is terminal and audited; it retains staging, evidence and checkpoints, releases only that run's claims and never starts a replacement. A cancelled scheduled prerequisite is not success. Do not expose it to an analytics reader merely because the OAuth scope is named mcp.read.

Graph relationship status/owner-name fields are available through existing source/report tools, and the approved Group Activity binding uses existing dashboard mechanisms. Group Activity requires insights.read + evidence.read + collection.read + ad.read and root workspace. Missing/unreadable owners and incomplete directory-query coverage remain Unknown. App-wide sign-ins do not establish group access or membership usage.

Scheduler configuration uses /api/scheduler and Administrator → Scheduler; this revision adds no dedicated scheduler MCP tool. Per-source windows can be saved through existing collector profiles, and scheduled collector.run arguments can freeze window overrides. queue_collection_job still has no general manual windows argument; discover the actual schema instead of inventing one. Changes to saved profiles affect new runs, while resume retains frozen settings.
