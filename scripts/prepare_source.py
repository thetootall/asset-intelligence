"""Create a fresh-install source context. No remote writes, image push or deployment."""
import argparse, ast, hashlib, json, pathlib, shutil, subprocess
PIN = "3bcb99904730ffc410b5954ddd6d01c308db07fc"
ROOT = pathlib.Path(__file__).resolve().parents[1]
def replace_once(path, old, new):
    text = path.read_text(encoding="utf-8")
    if text.count(old) != 1:
        raise ValueError(f"Source contract changed: {path.name}")
    path.write_text(text.replace(old,new), encoding="utf-8", newline="\n")
def prepare(repository, destination):
    repository, destination = pathlib.Path(repository).resolve(), pathlib.Path(destination).resolve()
    head = subprocess.check_output(["git","-C",str(repository),"rev-parse","HEAD"],text=True).strip()
    if head != PIN: raise ValueError("Source HEAD does not match package source lock")
    if subprocess.check_output(["git","-c","core.longpaths=true","-C",str(repository),"status","--porcelain","--untracked-files=no"],text=True).strip():
        raise ValueError("Tracked source changes must not enter a release context")
    if destination.exists(): raise ValueError("Choose a new, empty build destination")
    source=repository/"software-asset-manager"
    destination.mkdir(parents=True)
    for name in ["src","web","migrations","migration-compat"]:
        shutil.copytree(source/name,destination/name)
    (destination/"config").mkdir()
    for name in ["connector-calls.json","scheduler.json","graph-relationships.json"]:
        shutil.copy2(source/"config"/name,destination/"config"/name)
    (destination/"tests").mkdir()
    for name in ["shell.test.mjs","scheduler-admin.test.mjs","administrator.test.mjs","delta-recovery.test.mjs"]:
        shutil.copy2(source/"tests"/name,destination/"tests"/name)
    # Embedded Rust unit-test fixtures; excluded by the upstream Docker context allowlist.
    shutil.copytree(source/"docs/examples",destination/"docs/examples")
    bundle=ast.parse((repository/"scripts/Bundle-PortfolioQuality.py").read_text(encoding="utf-8"))
    bundle_files=next(ast.literal_eval(n.value) for n in bundle.body if isinstance(n,ast.Assign) and any(isinstance(t,ast.Name) and t.id=="FILES" for t in n.targets))
    hashes={}
    for name in bundle_files:
        target=destination/"quality-runtime"/name
        target.parent.mkdir(parents=True,exist_ok=True)
        shutil.copy2(repository/name,target)
        hashes[name]=hashlib.sha256(target.read_bytes()).hexdigest()
    (destination/"quality-runtime/manifest.json").write_text(json.dumps(hashes,indent=2),encoding="utf-8")
    for name in ["Cargo.toml","Cargo.lock","Dockerfile",".dockerignore"]:
        shutil.copy2(source/name,destination/name)
    # Current upstream includes this JSON at Rust compile time but omits it from
    # its Docker allowlist. Keep the recipient context complete without widening it.
    replace_once(destination/".dockerignore","!config/scheduler.json\n","!config/scheduler.json\n!config/graph-relationships.json\n")
    # The current Group Activity handler has source-level authorization, but its
    # GET route is missing from the outer capability registry and returns 403.
    replace_once(destination/"src/access.rs",'        "/api/insights/dashboard/domains",\n',
                 '        "/api/insights/dashboard/domains",\n        "/api/insights/dashboard/groups",\n')
    (destination/"scripts").mkdir()
    shutil.copy2(source/"scripts/Read-ExchangeAuthority.ps1",destination/"scripts/Read-ExchangeAuthority.ps1")
    seed=destination/"migrations/0035_portfolio_approval_seed.sql"
    original=seed.read_text(encoding="utf-8")
    schema=original[original.index("CREATE TABLE"):original.index("INSERT INTO platform_portfolio_approval_seeds")]
    seed.write_text("-- Recipient edition: schema only; no original-organization records.\n"+schema,encoding="utf-8",newline="\n")
    replace_once(destination/"src/tenants.rs","    current().is_none()\n}","    current().is_none() && option_env!(\"SAM_RECIPIENT_BUILD\") != Some(\"1\")\n}")
    replace_once(destination/"src/tenants.rs",'\"name\":\"Datasite\"','\"name\":std::env::var(\"SAM_ROOT_DISPLAY_NAME\").unwrap_or_else(|_| \"Organization\".into())')
    gate='''    if option_env!("SAM_RECIPIENT_BUILD") == Some("1") {
        let edition: Option<String> = sqlx::query_scalar(
            "SELECT edition FROM public.collector_deployment_edition WHERE id=true"
        ).fetch_optional(pool).await?;
        anyhow::ensure!(edition.as_deref() == Some("recipient-v1"), "Recipient database bootstrap required");
    }
'''
    signature="async fn apply_pending(pool: &sqlx::PgPool) -> Result<()> {\n    use sqlx::migrate::Migrate;\n"
    replace_once(destination/"src/schema_bootstrap.rs",signature,signature+gate)
    replace_once(destination/"Dockerfile","WORKDIR /app\n","WORKDIR /app\nENV SAM_RECIPIENT_BUILD=1\n")
    manifest={"edition":"recipient-v1","sourceCommit":PIN,"schemaSeedRemoved":35,"files":{}}
    for path in sorted(destination.rglob("*")):
        if path.is_file(): manifest["files"][path.relative_to(destination).as_posix()]=hashlib.sha256(path.read_bytes()).hexdigest()
    (destination/"recipient-build.json").write_text(json.dumps(manifest,indent=2),encoding="utf-8")
    return manifest
if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__); p.add_argument("--repository",required=True); p.add_argument("--output",required=True)
    a=p.parse_args(); m=prepare(a.repository,a.output); print(f"Prepared {len(m['files'])} files for {m['edition']}. No image built or deployed.")

