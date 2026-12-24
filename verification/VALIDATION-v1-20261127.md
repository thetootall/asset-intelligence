# Local validation record


Verified November 27, 2026. **No Azure deployment, Entra change, registry push or live collection was performed.**

| Check | Result |
|---|---|
| Azure Bicep | Compiled with Bicep 0.47.16; no diagnostics |
| Entra Bicep | Compiled with Microsoft Graph extension 1.0.0; no diagnostics |
| Package tests | 15 passed |
| Deployment guards | Azure, Entra, Runtime and secret initialization refused execution without -Apply, before any Azure CLI/kubectl call |
| PowerShell scripts | Parsed without syntax errors |
| Recipient source | 309 file hashes matched the prepared manifest; pinned clean source checkout retained |
| Rust application tests | 234 passed, 0 failed, 35 ignored because they require additional external fixtures |
| Full release image | Local linux/amd64 Docker build passed, including the Exchange PowerShell/module layer; runs as UID/GID 10001 |
| Database integration | Bootstrap rerun passed; migrations through 0071 completed; zero original approval seeds and zero accepted source documents |
| Database separation | SQL bootstrap and recipient application both refused an unmarked existing application database |
| Management pages | Both services became ready; all 11 tab labels present in returned pages; anonymous management requests denied |
| Management read APIs | 10 returned valid JSON successfully: permissions, request activity, API contracts, MCP administration, database, tenant workspaces, collector status, endpoints, sources and delta status |
| Kubernetes resources | 42 resources: 38 valid, 0 invalid, 0 errors; 4 SecretProviderClass resources skipped because the Azure CSI CRD schema was not included |
| nginx | Packaged configuration passed nginx -t as nonroot with a read-only container and local test certificate |
| OAuth2 Proxy | Packaged settings passed --config-test; discovery disabled only for this offline test |
| Cleanup | Disposable integration-test containers and internal network removed after each test |

Local release image ID:
`sha256:fce930c5285224db2563bca6518a1746d64890ae1aa624399b1fbc3c1ddcb0b5`

This is a local build identity, not a published ACR reference. The image was not uploaded or embedded in the ZIP; its complete prepared source and build helper are included.

## Repeat the checks

From the package directory:

```powershell
./scripts/Invoke-Deployment.ps1
./tests/Test-DeploymentGuards.ps1
python scripts/verify_source.py --source application
python scripts/render.py --config config/example.json --output build/example --example
./scripts/Build-RecipientImage.ps1
python tests/local_smoke.py --image collector-recipient:recipient-v1 --report build/release-smoke.json
python tests/proxy_config.py
```

The Docker integration test uses a uniquely named internal network and disposable PostgreSQL storage, with synthetic local credentials. It runs migrations and read-only management requests. It never launches collection or accesses Azure. Test logs and intermediate manifests belong under ignored `build/`.

## Limits of this evidence

The page test checks tab markup and anonymous denial, not browser JavaScript interaction or real Entra sign-in. Proxy configuration checks do not prove token issuance, group resolution or callback compatibility against a tenant. The schema validator did not validate Azure CSI custom resources. ARM provisioning, AKS admission, workload-token exchange, vault authorization, Azure PostgreSQL TLS, actual API consent and licensed data access are untested until a future authorized installation.

[ACCEPTANCE.md](../ACCEPTANCE.md) deliberately records those checks as pending. Local build success is not a production readiness claim.
