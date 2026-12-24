# Local validation — package v3

December 17, 2026 · Source 3bcb99904730ffc410b5954ddd6d01c308db07fc · **Not deployed**

| Check | Current result |
|---|---|
| Azure / Entra / provider-secret Bicep | All three entry points compile; Microsoft Graph extension 1.0.0, Bicep 0.47.16 |
| Package checks | 21 passed, including node-count/schema rejection, replica placement, rolling-update/disruption-budget selectors, separate image pins and existing identity/permission guards |
| Deployment guards | All apply stages and secret initialization stop before Azure CLI/kubectl without -Apply; PowerShell scripts parse |
| Example rendering | Four local phases render successfully; example inputs remain barred from a real installation |
| Prepared source | 388 file hashes and exact inventory verified, including recipe, scheduler and relationship JSON plus UI fixtures |
| Rust unit/transport tests | Final prepared source: 295 passed, 0 failed; 53 database/external-fixture tests ignored by the default run |
| Additional database fixtures | 12 distinct ignored tests passed separately: scope lifecycle/migration, scheduler, nightly restart/dependencies/windows, cancellation, dispatcher ownership, Endpoint recovery and incremental Graph/reporting |
| JavaScript behavior fixtures | Administrator, Scheduler and collection recovery files passed under Node's test runner using a simulated DOM |
| Release image | Final linux/amd64 image built successfully, including Exchange module verification; UID/GID 10001 |
| Fresh database | Bootstrap rerun and migrations through 0087 passed; zero original approval seeds and zero accepted source documents |
| Recipient v2 → v3 | Local 0082 database migrated through 0087; synthetic existing permission policy preserved; management, reporting and profile checks passed again |
| Database isolation | Bootstrap and compiled recipient image refuse an unmarked existing application database |
| Management interface | Both services ready; all 12 tab labels served; anonymous management requests denied; 12 read APIs return JSON |
| Scheduler | Eight bundled jobs visible, effective scheduling disabled, viewer denied |
| Group Activity | Full application route responds to an administrator; a reader with insights/evidence/collection access but no ad.read receives 403 |
| Configuration APIs | Administrator alone denied full-profile editing; explicit Collector Editor grant succeeds; preview/full recipe round trip/version conflict pass; changes queue zero jobs and publish zero evidence |
| Jamf | Unconfigured status responds successfully; no provider credentials or live inventory calls used |
| Integrity and collateral | Prior v1/v2 ZIP hashes unchanged; isolated source checkout clean; package Python syntax and local guide links checked; original PNG and both copies have identical SHA-256 |

## Evidence and findings

- [Package/Bicep checks](verification/package-checks-v3.txt), [deployment guards](verification/deployment-guards-v3.txt), [Rust results](verification/rust-tests-v3.txt), [UI results](verification/ui-tests-v3.txt).
- [Eleven database fixtures](verification/configuration-fixtures-v3.json) plus [the isolated Scheduler rerun](verification/scheduler-recheck-v3.json) establish 12 distinct passes. The first Scheduler fixture attempt returned 503 because the expected controller deployment state was unavailable. An unchanged isolated rerun passed. The cause was not conclusively established; these results do not establish freedom from intermittent scheduling races.
- The incremental Graph fixture includes independent relationship snapshots, unchanged-delta/resume/removal cases and a Group Activity handler response. Database fixtures ran before the final capability-registry correction; database and reporting-handler code did not change afterward. Final default tests and full release HTTP checks ran after the correction.
- The first full-image Group Activity request exposed a missing GET capability registry entry in the reviewed source. The package adds that specific read contract; handler permissions remain intact. Source preparation also fixes the Docker relationship-config allowlist. Both corrections are reproducible and described in [SOURCE-EDITION.md](SOURCE-EDITION.md). The original source repository was not edited.
- [Final image build](verification/release-build-v3.txt), [image metadata](verification/image-v3.json), [fresh-release checks](verification/release-smoke-v3.json) and [v2 upgrade checks](verification/upgrade-smoke-v3.json) record the final image behavior.

Local image ID: `sha256:cb6b54cafe6b82a6c9f7fb6ca5ef29c2b78c5db5ca84904606ec847f817da4c8`. This is local Docker evidence, not a published ACR reference. The ZIP contains source and build scripts, not the image.

## Repeat the checks

Run from the package directory. Use actual existing Cargo cache names for database fixtures.

```powershell
./scripts/Invoke-Deployment.ps1
./tests/Test-DeploymentGuards.ps1
python scripts/verify_source.py --source application
python scripts/render.py --config config/example.json --output build/example --example
./scripts/Build-RecipientImage.ps1
python tests/local_smoke.py --image collector-recipient:recipient-v3 --report build/release-smoke-v3.json
# Optional: requires the preserved local v2 recipient image.
python tests/local_smoke.py --image collector-recipient:recipient-v3 --previous-image collector-recipient:recipient-v2 --report build/upgrade-smoke-v3.json
python tests/configuration_fixtures.py --target-volume <existing-target-cache> --registry-volume <existing-registry-cache> --report build/configuration-fixtures-v3.json
# From application/:
node --test tests/administrator.test.mjs tests/scheduler-admin.test.mjs tests/delta-recovery.test.mjs
```

Test networks are internal, PostgreSQL storage is disposable tmpfs, and named/labelled test containers are removed in finally blocks. Provider interactions in the database fixtures use mocks. No Azure resources, directory objects, credentials, live provider data or registry were changed.

## Acceptance limits

These checks do not prove Entra sign-in/token issuance, real group claims or overage, native MCP client acceptance, workload federation, AKS admission/placement/surge/failover, vault networking/secret authorization, Azure PostgreSQL TLS, real Graph/provider permissions, licensed API availability or restore readiness. The 41 remaining ignored tests were not run. HTTP checks inspect markup/APIs; simulated-DOM fixtures are not rendered-browser acceptance. No production throughput or latency benchmark was performed.

The additional database fixtures use the real recipient marker in a disposable PostgreSQL template; the compiled edition guard remains enabled. The synthetic v2 upgrade does not certify arbitrary mixed web/worker releases or a running tenant with active jobs and production-sized evidence. Keep both release pins coordinated and complete [ACCEPTANCE.md](ACCEPTANCE.md) before enabling collection.

Historical evidence remains in [the v1 record](verification/VALIDATION-v1-20261127.md) and [the v2 record](verification/VALIDATION-v2-20261211.md). Older SVG/PPTX/Word compilations have not been regenerated. The supplied PNG is preserved with updated presenter notes.

