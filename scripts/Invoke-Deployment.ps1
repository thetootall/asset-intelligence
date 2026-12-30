# No deployment occurs without an explicit Stage and -Apply.
[CmdletBinding(SupportsShouldProcess)]
param(
  [ValidateSet('Build','Configure','Azure','Entra','Runtime')][string]$Stage='Build',
  [string]$Config,
  [string]$Permissions,
  [string]$Kubeconfig,
  [string]$Context,
  [string]$Bicep='bicep',
  [string]$Python='python',
  [switch]$Apply
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$PackageRoot=Split-Path $PSScriptRoot
$Build=Join-Path $PackageRoot 'build'
New-Item -ItemType Directory -Path $Build -Force | Out-Null
function Invoke-Checked([string]$File,[string[]]$Arguments) {
  & $File @Arguments
  if($LASTEXITCODE -ne 0){throw "$File failed with exit code $LASTEXITCODE"}
}
if($Stage -eq 'Build'){
  Invoke-Checked $Bicep @('build',(Join-Path $PackageRoot 'bicep/main.bicep'),'--outfile',(Join-Path $Build 'azure.json'))
  Invoke-Checked $Bicep @('build',(Join-Path $PackageRoot 'bicep/entra/main.bicep'),'--outfile',(Join-Path $Build 'entra.json'))
  Invoke-Checked $Bicep @('build',(Join-Path $PackageRoot 'bicep/provider-secret-access.bicep'),'--outfile',(Join-Path $Build 'provider-secret-access.json'))
  Invoke-Checked $Python @((Join-Path $PackageRoot 'tests/test_package.py'))
  Write-Output 'Local checks completed. Nothing deployed.'
  return
}
if($Stage -eq 'Configure'){
  # Interactive naming questions. Writes a local config only.
  $arguments=@((Join-Path $PSScriptRoot 'configure.py'))
  if($Config){$arguments+=@('--config',$Config)}
  Invoke-Checked $Python $arguments
  return
}
if(-not $Apply){throw 'Deployment disabled. Review the package and explicitly provide -Apply for a later authorized deployment.'}
if(-not $Config){throw 'Provide a recipient config file. Create one with -Stage Configure.'}
Invoke-Checked $Python @((Join-Path $PSScriptRoot 'render.py'),'--config',$Config,'--validate-inputs')
$c=Get-Content -LiteralPath $Config -Raw | ConvertFrom-Json -AsHashtable
if($c.edition -ne 'recipient-v1'){throw 'Recipient edition required.'}
if($c.prefix -notmatch '^[a-z][a-z0-9-]{2,11}$'){throw 'Prefix must be 3-12 lowercase letters, digits or hyphens.'}
if(-not $c.operatorCidrs -or $c.operatorCidrs -contains '0.0.0.0/0'){throw 'Restricted operator CIDRs are required.'}
foreach($key in @('identityTenantId','subscriptionId')) { [void][guid]::Parse($c[$key]); if($c[$key].StartsWith('00000000-')){throw "Example $key"} }
if($c.hostname -match 'example\.com|[^a-z0-9.-]'){throw 'Set a valid recipient hostname.'}
$account=& az account show -o json | ConvertFrom-Json
if($LASTEXITCODE -ne 0 -or $account.tenantId -ne $c.identityTenantId -or $account.id -ne $c.subscriptionId){throw 'Azure tenant/subscription mismatch. Select the recipient context explicitly.'}
Write-Output 'Names for this installation:'
Invoke-Checked $Python @((Join-Path $PSScriptRoot 'configure.py'),'--config',$Config,'--show')
$resourceNames=if($c.Keys -contains 'resourceNames'){$c['resourceNames']}else{@{}}
$applicationName=if($c.Keys -contains 'applicationName'){$c['applicationName']}else{'Collector'}
if(-not $PSCmdlet.ShouldProcess("$($c.identityTenantId)/$($c.resourceGroup)","Apply $Stage recipient deployment")){return}
function Write-Parameters($Values,$Path) {
  $parameters=@{}
  foreach($key in $Values.Keys){$parameters[$key]=@{value=$Values[$key]}}
  @{ '$schema'='https://schema.management.azure.com/schemas/2019-04-01/deploymentParameters.json#'; contentVersion='1.0.0.0'; parameters=$parameters } | ConvertTo-Json -Depth 60 | Set-Content -LiteralPath $Path -Encoding utf8
}
if($Stage -eq 'Azure'){
  if($c.kubernetesVersion -match 'REPLACE|^$'){throw 'Choose a supported Kubernetes version.'}
  if(-not $env:SAM_DB_ADMIN_PASSWORD -or -not $env:SAM_DB_RUNTIME_PASSWORD){throw 'Set SAM_DB_ADMIN_PASSWORD and SAM_DB_RUNTIME_PASSWORD from your secure password store. Reuse on reruns.'}
  $exists=& az group exists --name $c.resourceGroup --subscription $c.subscriptionId
  if($LASTEXITCODE -ne 0){throw 'Resource group lookup failed'}
  if($exists -eq 'true'){
    $rg=& az group show --name $c.resourceGroup -o json | ConvertFrom-Json -AsHashtable
    if($LASTEXITCODE -ne 0 -or $rg.tags.edition -ne 'recipient-v1'){throw 'Existing resource group is not marked recipient-v1'}
  }else{
    Invoke-Checked 'az' @('group','create','--name',$c.resourceGroup,'--location',$c.location,'--tags','edition=recipient-v1','--output','none')
  }
  $values=@{prefix=$c.prefix;resourceNames=$resourceNames;location=$c.location;identityTenantId=$c.identityTenantId;operatorCidrs=$c.operatorCidrs;aksAdminGroupObjectIds=$c.aksAdminGroupObjectIds;credentialOperatorObjectIds=$c.ownerObjectIds;kubernetesVersion=$c.kubernetesVersion;nodeCount=$c.nodeCount;databaseAdminPassword=$env:SAM_DB_ADMIN_PASSWORD;runtimeDatabasePassword=$env:SAM_DB_RUNTIME_PASSWORD}
  # Temporary secret-bearing parameters: unique file, never printed, exact-file cleanup.
  $temp=Join-Path ([IO.Path]::GetTempPath()) ("collector-parameters-"+[guid]::NewGuid().ToString('N')+'.json')
  try {
    Write-Parameters $values $temp
    $raw=& az deployment group create --name collector-foundation --resource-group $c.resourceGroup --template-file (Join-Path $PackageRoot 'bicep/main.bicep') --parameters "@$temp" --query properties.outputs.runtime.value -o json
    if($LASTEXITCODE -ne 0){throw 'Azure deployment failed'}
    $raw | Set-Content -LiteralPath (Join-Path $Build 'azure-outputs.json') -Encoding utf8
  } finally { if(Test-Path -LiteralPath $temp){Remove-Item -LiteralPath $temp -Force} }
  Write-Output 'Copy build/azure-outputs.json into config.runtime before the Entra stage.'
}elseif($Stage -eq 'Entra'){
  if(-not $Permissions){throw 'Resolve and review the recipient permission file first.'}
  $p=Get-Content -LiteralPath $Permissions -Raw | ConvertFrom-Json -AsHashtable
  if($p.tenantId -ne $c.identityTenantId -or $p.offlineFixture){throw 'Permission evidence must come from this recipient directory, not a fixture.'}
  if($c.runtime.oidcIssuer -match 'example|^$'){throw 'Use the actual AKS OIDC issuer.'}
  $values=@{prefix=$c.prefix;applicationName=$applicationName;hostname=$c.hostname;oidcIssuer=$c.runtime.oidcIssuer;ownerObjectIds=$c.ownerObjectIds;administratorObjectIds=$c.administratorObjectIds;viewerObjectIds=$c.viewerObjectIds;editorObjectIds=$c.editorObjectIds;collectionApis=$p.collectionApis;mcpClients=$c.mcpClients}
  $params=Join-Path $Build 'entra.parameters.json'; Write-Parameters $values $params
  $raw=& az deployment group create --name collector-entra --resource-group $c.resourceGroup --template-file (Join-Path $PackageRoot 'bicep/entra/main.bicep') --parameters "@$params" --query properties.outputs -o json
  if($LASTEXITCODE -ne 0){throw 'Entra deployment failed'}
  $raw | Set-Content -LiteralPath (Join-Path $Build 'entra-outputs.json') -Encoding utf8
  Write-Output 'Copy identities.value into config.identities. Save exact client registrations for later MCP activation.'
}else{
  if(-not $Kubeconfig -or -not $Context){throw 'Explicit recipient kubeconfig and context are required.'}
  $rendered=Join-Path $Build 'recipient'
  Invoke-Checked $Python @((Join-Path $PackageRoot 'scripts/render.py'),'--config',$Config,'--output',$rendered)
  $k=@('--kubeconfig',$Kubeconfig,'--context',$Context,'--namespace','software-asset-manager')
  # No access to an implicit current-context.
  $contextInfo=& kubectl --kubeconfig $Kubeconfig --context $Context config view --minify -o json | ConvertFrom-Json
  if($LASTEXITCODE -ne 0 -or $contextInfo.clusters[0].name -ne $c.runtime.aksName){throw 'Kubeconfig cluster name does not match the recipient AKS output.'}
  Invoke-Checked 'kubectl' ($k+@('apply','-f',(Join-Path $rendered '00-prerequisites.json')))
  foreach($file in @('10-bootstrap.json','20-migrate.json')){
    $phase=Join-Path $rendered $file
    $job=(Get-Content -LiteralPath $phase -Raw | ConvertFrom-Json).items[0].metadata.name
    Invoke-Checked 'kubectl' ($k+@('apply','-f',$phase))
    Invoke-Checked 'kubectl' ($k+@('wait','--for=condition=complete',"job/$job",'--timeout=7200s'))
  }
  Invoke-Checked 'kubectl' ($k+@('apply','-f',(Join-Path $rendered '30-runtime.json')))
  foreach($name in @('software-asset-manager','software-asset-manager-service','collector-oauth','collector-resolver','collector-gateway')){
    Invoke-Checked 'kubectl' ($k+@('rollout','status',"deployment/$name",'--timeout=600s'))
  }
  Write-Output 'Services rolled out. Browser/MCP/collection acceptance is still required. No collection was started.'
}



