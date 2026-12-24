[CmdletBinding()]
param(
  [string]$Repository,
  [string]$Destination,
  [string]$Tag='collector-recipient:recipient-v3',
  [string]$Python='python'
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$PackageRoot=Split-Path $PSScriptRoot
if($Tag -notmatch '^[a-z0-9][a-z0-9./:_-]+$'){throw 'Invalid local image tag'}
if($Repository){
  if(-not $Destination){throw 'A new destination is required when preparing from a checkout'}
  & $Python (Join-Path $PSScriptRoot 'prepare_source.py') --repository $Repository --output $Destination
  if($LASTEXITCODE -ne 0){throw 'Recipient source preparation failed'}
}else{
  if(-not $Destination){$Destination=Join-Path $PackageRoot 'application'}
}
& $Python (Join-Path $PSScriptRoot 'verify_source.py') --source $Destination
if($LASTEXITCODE -ne 0){throw 'Recipient source verification failed'}
& docker build --platform linux/amd64 --tag $Tag --file (Join-Path $Destination 'Dockerfile') $Destination
if($LASTEXITCODE -ne 0){throw 'Local image build failed'}
Write-Output "Built local image $Tag. No image was pushed and no deployment was performed."
