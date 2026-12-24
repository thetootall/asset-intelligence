# Local validation — package v2

December 11, 2026 · Source 6f1fd5886714acfc8c6f4aa6b2ec5c432c9c4643 · **Not deployed**

| Check | Current result |
|---|---|
| Azure / Entra / optional provider-secret Bicep | All three entry points compile; Graph extension 1.0.0, Bicep 0.47.16 |
| Package checks | 19 passed, including independent controller/worker pin selection, MCP group-role mapping, digest requirements and explicit v1 config rejection |
| Deployment guards | All apply stages and secret initialization stop before Azure CLI/kubectl without -Apply |
| PowerShell | Package scripts parse without errors |
| Prepared source | 365 file hashes verified, including config/connector-calls.json; exact source inventory checked |
| Rust unit/transport tests | 275 passed, 0 failed; 46 database/external-fixture tests ignored by the default run |
| Additional database fixtures | 2 of those ignored tests run separately and passed: collector_scope_lifecycle and collector_scope_legacy_migration |
| Release image | Full linux/amd64 build passed, including Exchange PowerShell/module layers; UID/GID 10001 |
| Fresh database | Bootstrap rerun and migrations through 0082 passed; zero original approval seeds and zero accepted source documents |
| Recipient v1 → v2 | Local 0071 database migrated through 0082; synthetic existing permission policy preserved; management/profile checks passed again |
| Database isolation | Bootstrap and compiled recipient image refuse an unmarked existing application database |
| Management interface | Both services ready; all 11 tab labels served; anonymous management requests denied; 10 existing read APIs return JSON |
| Configuration APIs | Administrator alone denied full-profile editing; explicit Collector Editor grant succeeds; preview/full recipe round trip/version conflict pass; configuration changes queue zero jobs and publish zero evidence |
| Jamf | Unconfigured status endpoint responds successfully; no provider credentials or inventory calls used |
| Collateral | Supplied PNG copied without alteration to package and takeaway folder; SHA-256 equality verified |

The two additional database fixtures exercise saved scopes, frozen jobs, later configuration changes, follow-up inheritance, legacy configuration migration and prefixed workspace tables. They use an isolated PostgreSQL template containing the recipient marker. The application guard remains enabled; fresh/unmarked database separation is tested separately with the release image.

The first fixture attempt lacked SAM_QUALITY_RUNTIME; its runner now points to the included quality-runtime directory. The first profile round-trip assertion expected unsorted M365 periods; the corrected fixture uses the API's canonical sorted order. Both reruns passed. No application behavior was changed to satisfy those assertions.

Local image ID: `sha256:e092e9362984ccf689e97cbb95f8c2c1b6c2f5e8f235661f803519acd1cd1da7`. This is local build evidence, not a published ACR reference. Images are not embedded in the ZIP; prepared source and build scripts are included.

## Repeat the checks

```powershell
./scripts/Invoke-Deployment.ps1
./tests/Test-DeploymentGuards.ps1
python scripts/verify_source.py --source application
python scripts/render.py --config config/example.json --output build/example --example
./scripts/Build-RecipientImage.ps1
python tests/local_smoke.py --image collector-recipient:recipient-v2 --report build/release-smoke-v2.json
# Optional: requires the preserved local v1 recipient image.
python tests/local_smoke.py --image collector-recipient:recipient-v2 --previous-image collector-recipient:recipient-v1 --report build/upgrade-smoke-v2.json
# Uses existing Cargo caches; no new anonymous test volumes.
python tests/configuration_fixtures.py --target-volume <existing-target-cache> --registry-volume <existing-registry-cache> --report build/configuration-fixtures.json
```

Test networks are internal, PostgreSQL storage is disposable tmpfs, and named/labelled containers are removed in finally blocks. No Azure resources, directory objects, credentials, provider data or registry were changed.

## Acceptance limits

These are local source, container, HTTP and synthetic database checks. They do not prove Entra sign-in/token issuance, actual group claims or overage, native MCP client acceptance, federation, AKS admission, vault networking/secret authorization, Azure PostgreSQL TLS, real Graph/provider permissions, licensed API availability or restore readiness. The 44 remaining ignored tests were not run in this release check. Management checks inspect page markup and APIs, not rendered browser interaction.

No compatibility is claimed for arbitrary mixed web/worker versions. The optional v1 migration check covers a local synthetic database, not a running tenant with active jobs or production-sized evidence. Native MCP roles are wired by templates; recipient claim/role and signed-client acceptance remain in [ACCEPTANCE.md](../ACCEPTANCE.md).

Prior v1 test results remain in [the historical November 27 record](VALIDATION-v1-20261127.md). Old SVG/PPTX/Word compilations have not been regenerated; the supplied engine illustration and presenter notes are added as separate collateral.
