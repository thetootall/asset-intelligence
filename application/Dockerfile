FROM rust:1-bookworm AS build
WORKDIR /app
ENV SAM_RECIPIENT_BUILD=1
# The allowlist in .dockerignore keeps exports, imports and credentials out of
# the build context. The checked-in lockfile fixes application dependencies.
COPY . .
# Force this crate to recompile its embedded web assets and migrations when the
# Docker layer changes, even when restored Cargo artifacts have newer timestamps.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    touch src/main.rs && cargo build --release --locked && cp target/release/software-asset-manager /app/software-asset-manager

FROM mcr.microsoft.com/dotnet/sdk:8.0-bookworm-slim AS exchange-dependencies
WORKDIR /src
# Exchange 3.10.1 bundles older cryptography/JSON libraries. Resolve patched
# packages and their dependency graph, including an accurate .deps.json manifest.
RUN <<'EOF'
cat > ExchangeSecurity.csproj <<'PROJECT'
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup><TargetFramework>net8.0</TargetFramework><CopyLocalLockFileAssemblies>true</CopyLocalLockFileAssemblies></PropertyGroup>
  <ItemGroup>
    <PackageReference Include="System.Security.Cryptography.Pkcs" Version="10.0.16" />
    <PackageReference Include="System.Text.Json" Version="10.0.16" />
  </ItemGroup>
</Project>
PROJECT
dotnet build --configuration Release --output /patched
EOF

FROM debian:bookworm-slim AS exchange-reader
# Keep the 7.4 LTS line, but replace its stale bundled .NET runtime. Verify the
# upstream release archive before executing it; only PowerShell/modules are copied.
RUN apt-get update && apt-get install --no-install-recommends --yes ca-certificates curl python3 libicu72 libgssapi-krb5-2 zlib1g \
    && (curl --fail --location --retry 3 --connect-timeout 10 --max-time 120 https://github.com/PowerShell/PowerShell/releases/download/v7.4.22/powershell-7.4.22-linux-x64.tar.gz -o /tmp/powershell.tar.gz \
        || curl --fail --location --retry 3 --connect-timeout 10 --max-time 120 -H 'Accept: application/octet-stream' https://api.github.com/repos/PowerShell/PowerShell/releases/assets/675628736 -o /tmp/powershell.tar.gz) \
    && echo '9de443bef974f219c98a33b0f4096aace7f30b42188f37a1b14c5da7e82c8a6a  /tmp/powershell.tar.gz' | sha256sum --check \
    && mkdir -p /opt/microsoft/powershell/7 \
    && tar -xzf /tmp/powershell.tar.gz -C /opt/microsoft/powershell/7 \
    && chmod +x /opt/microsoft/powershell/7/pwsh
RUN ["/opt/microsoft/powershell/7/pwsh", "-NoLogo", "-NoProfile", "-Command", "$ErrorActionPreference = 'Stop'; Save-Module ExchangeOnlineManagement -RequiredVersion 3.10.1 -Path /opt/sam-modules -Repository PSGallery -Force"]
COPY --from=exchange-dependencies /patched /patched
RUN python3 - <<'PY'
import json, pathlib, shutil
module = pathlib.Path('/opt/sam-modules/ExchangeOnlineManagement/3.10.1/netCore')
manifest = module / 'Microsoft.Exchange.Management.ExoPowershellGalleryModule.deps.json'
original = json.loads(manifest.read_text())
patched = json.loads(pathlib.Path('/patched/ExchangeSecurity.deps.json').read_text())
packages = {key: value for key, value in patched['libraries'].items() if value['type'] == 'package'}
versions = dict(key.rsplit('/', 1) for key in packages)
for name in ['System.Security.Cryptography.Pkcs', 'Microsoft.Bcl.Cryptography', 'System.Text.Json']:
    assert versions[name] == '10.0.16', (name, versions.get(name))
for key in list(original['libraries']):
    if key.rsplit('/', 1)[0] in versions:
        del original['libraries'][key]
original['libraries'].update(packages)
new_target = next(iter(patched['targets'].values()))
for target in original['targets'].values():
    for key in list(target):
        if key.rsplit('/', 1)[0] in versions:
            del target[key]
    target.update({key: new_target[key] for key in packages})
    for library in target.values():
        for name in library.get('dependencies', {}):
            if name in versions:
                library['dependencies'][name] = versions[name]
for dll in pathlib.Path('/patched').glob('*.dll'):
    if dll.name != 'ExchangeSecurity.dll':
        shutil.copy2(dll, module / dll.name)
for dll in pathlib.Path('/patched/runtimes').glob('**/*.dll'):
    destination = module / dll.relative_to('/patched')
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(dll, destination)
manifest.write_text(json.dumps(original, indent=2))
PY

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get upgrade --yes \
    && apt-get install --no-install-recommends --yes ca-certificates curl python3 libicu72 libgssapi-krb5-2 zlib1g \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 app \
    && useradd --uid 10001 --gid app --create-home --shell /usr/sbin/nologin app
COPY --from=build /app/software-asset-manager /usr/local/bin/software-asset-manager
COPY --from=exchange-reader /opt/microsoft/powershell/7 /opt/microsoft/powershell/7
COPY --from=exchange-reader /opt/sam-modules /opt/sam-modules
RUN ln -s /opt/microsoft/powershell/7/pwsh /usr/local/bin/pwsh
ENV PSModulePath=/opt/sam-modules:/opt/microsoft/powershell/7/Modules
ENV POWERSHELL_TELEMETRY_OPTOUT=1
ENV XDG_CACHE_HOME=/tmp/sam-cache
COPY quality-runtime /opt/sam-quality
ENV SAM_QUALITY_RUNTIME=/opt/sam-quality
USER 10001:10001
RUN ["pwsh", "-NoLogo", "-NoProfile", "-Command", "$ErrorActionPreference = 'Stop'; Import-Module ExchangeOnlineManagement -RequiredVersion 3.10.1; Get-Command Connect-ExchangeOnline | Select-Object Name; $PSVersionTable.PSVersion.ToString()"]
ENV BIND_ADDR=0.0.0.0:8080
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
    CMD curl --fail --silent --show-error http://127.0.0.1:8080/readyz || exit 1
ENTRYPOINT ["/usr/local/bin/software-asset-manager"]
CMD ["serve"]
