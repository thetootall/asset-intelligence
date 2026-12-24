$ErrorActionPreference='Stop'
$PackageRoot=Split-Path $PSScriptRoot
$script:Calls=0
function az {$script:Calls++; throw 'Unexpected Azure CLI call'}
function kubectl {$script:Calls++; throw 'Unexpected kubectl call'}
foreach($stage in @('Azure','Entra','Runtime')){
  $denied=$false
  try { & (Join-Path $PackageRoot 'scripts/Invoke-Deployment.ps1') -Stage $stage }
  catch {if($_.Exception.Message -like 'Deployment disabled*'){$denied=$true}else{throw}}
  if(-not $denied){throw "Stage $stage did not require explicit -Apply"}
}
$denied=$false
try { & (Join-Path $PackageRoot 'scripts/Initialize-RuntimeSecrets.ps1') -Config missing -CertificatePem missing -PrivateKeyPem missing }
catch {if($_.Exception.Message -like 'Secret writes disabled*'){$denied=$true}else{throw}}
if(-not $denied -or $script:Calls){throw 'Cloud side-effect guard failed'}
Write-Output 'Passed: all apply stages and secret writes stop before Azure CLI/kubectl without -Apply.'
