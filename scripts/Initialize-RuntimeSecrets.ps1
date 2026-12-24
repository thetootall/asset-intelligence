[CmdletBinding(SupportsShouldProcess)]
param([Parameter(Mandatory)][string]$Config,[Parameter(Mandatory)][string]$CertificatePem,[Parameter(Mandatory)][string]$PrivateKeyPem,[string]$EntraOutputs,[switch]$Apply)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if(-not $Apply){throw 'Secret writes disabled. Supply -Apply only during a later authorized deployment.'}
$c=Get-Content -LiteralPath $Config -Raw | ConvertFrom-Json -AsHashtable
if($c.edition -ne 'recipient-v1' -or $c.hostname -match 'example\.com'){throw 'Recipient config required'}
$a=& az account show -o json | ConvertFrom-Json
if($LASTEXITCODE -ne 0 -or $a.tenantId -ne $c.identityTenantId -or $a.id -ne $c.subscriptionId){throw 'Active tenant/subscription mismatch'}
$vault=$c.runtime.runtimeVaultName
if($vault -notmatch '^[a-z0-9-]{3,24}$'){throw 'Invalid vault name'}
$browser=[guid]::Parse($c.identities.browserObjectId).ToString()
$webClients=@($c.mcpClients | Where-Object kind -eq 'web')
$registrations=@()
if($webClients.Count){
  if(-not $EntraOutputs){throw 'Provide build/entra-outputs.json for configured confidential MCP clients'}
  $registrations=(Get-Content -LiteralPath $EntraOutputs -Raw | ConvertFrom-Json).clientRegistrations.value
}
$certificate=Get-Content -LiteralPath $CertificatePem -Raw
$key=Get-Content -LiteralPath $PrivateKeyPem -Raw
$parsed=[System.Security.Cryptography.X509Certificates.X509Certificate2]::CreateFromPem($certificate,$key)
if(-not $parsed.HasPrivateKey -or $parsed.NotAfter -le [DateTime]::UtcNow.AddDays(7)){throw 'TLS certificate/key invalid or expires within seven days'}
if($parsed.GetNameInfo([System.Security.Cryptography.X509Certificates.X509NameType]::DnsName,$false) -ne $c.hostname){throw 'TLS certificate primary DNS name must exactly match recipient hostname'}
if(-not $PSCmdlet.ShouldProcess("$vault in $($c.identityTenantId)",'Initialize browser credential, cookie secret and TLS secrets')){return}
function Get-Bearer([string]$Resource){
  $token=& az account get-access-token --resource $Resource -o json | ConvertFrom-Json
  if($LASTEXITCODE -ne 0){throw 'Credential acquisition failed'}
  return $token.accessToken
}
$graphHeaders=@{Authorization='Bearer '+(Get-Bearer 'https://graph.microsoft.com')}
$vaultHeaders=@{Authorization='Bearer '+(Get-Bearer 'https://vault.azure.net')}
function Invoke-RecipientGraph([string]$Method,[string]$Path,$Body=$null){
  $args=@{Uri="https://graph.microsoft.com/v1.0/$Path";Method=$Method;Headers=$graphHeaders;ContentType='application/json';TimeoutSec=30}
  if($null -ne $Body){$args.Body=($Body | ConvertTo-Json -Depth 15 -Compress)}
  Invoke-RestMethod @args
}
function Test-VaultSecret([string]$Name){
  try { [void](Invoke-RestMethod -Uri ('https://{0}.vault.azure.net/secrets/{1}?api-version=7.4' -f $vault,$Name) -Headers $vaultHeaders -TimeoutSec 30); return $true }
  catch { if([int]$_.Exception.Response.StatusCode -eq 404){return $false}; throw }
}
function Set-VaultSecret([string]$Name,[string]$Value){
  [void](Invoke-RestMethod -Method Put -Uri ('https://{0}.vault.azure.net/secrets/{1}?api-version=7.4' -f $vault,$Name) -Headers $vaultHeaders -ContentType 'application/json' -Body (@{value=$Value}|ConvertTo-Json -Compress) -TimeoutSec 30)
}
$app=Invoke-RecipientGraph GET "applications/$browser"
if($app.appId -ne $c.identities.browserClientId -or $app.uniqueName -ne "$($c.prefix)-collector-browser"){throw 'Browser application identity mismatch'}
if(-not (Test-VaultSecret 'browser-client-secret')){
  $credential=Invoke-RecipientGraph POST "applications/$browser/addPassword" @{passwordCredential=@{displayName='collector-browser-bootstrap';endDateTime=[DateTime]::UtcNow.AddMonths(6).ToString('o')}}
  try { Set-VaultSecret 'browser-client-secret' $credential.secretText }
  catch {
    try { [void](Invoke-RecipientGraph POST "applications/$browser/removePassword" @{keyId=$credential.keyId}) }
    catch { Write-Warning "Vault persistence and credential rollback failed. Review newly-created credential key $($credential.keyId)." }
    throw 'Browser credential could not be saved. No credential value was logged.'
  }
}
if(-not (Test-VaultSecret 'oauth-cookie-secret')){
  $bytes=[Security.Cryptography.RandomNumberGenerator]::GetBytes(32)
  Set-VaultSecret 'oauth-cookie-secret' ([Convert]::ToBase64String($bytes))
}
foreach($client in $webClients){
  if($client.name -notmatch '^[a-z0-9][a-z0-9-]{0,39}$'){throw 'Invalid MCP client name'}
  $matches=@($registrations | Where-Object name -eq $client.name)
  if($matches.Count -ne 1){throw 'Exactly one matching MCP registration output is required'}
  $id=[guid]::Parse($matches[0].objectId).ToString()
  $app=Invoke-RecipientGraph GET "applications/$id"
  if($app.appId -ne $matches[0].clientId -or $app.uniqueName -ne "$($c.prefix)-mcp-client-$($client.name)"){throw 'MCP application identity mismatch'}
  $secretName="mcp-client-$($client.name)"
  if(-not (Test-VaultSecret $secretName)){
    $credential=Invoke-RecipientGraph POST "applications/$id/addPassword" @{passwordCredential=@{displayName='collector-mcp-bootstrap';endDateTime=[DateTime]::UtcNow.AddMonths(6).ToString('o')}}
    try {Set-VaultSecret $secretName $credential.secretText}
    catch {
      try {[void](Invoke-RecipientGraph POST "applications/$id/removePassword" @{keyId=$credential.keyId})}
      catch {Write-Warning "Review newly-created MCP credential key $($credential.keyId) after persistence and rollback failure."}
      throw 'MCP credential could not be saved. No credential value was logged.'
    }
  }
}
$hasCertificate=Test-VaultSecret 'tls-certificate'
$hasKey=Test-VaultSecret 'tls-key'
if($hasCertificate -ne $hasKey){throw 'Partial existing TLS pair. Review and repair the exact vault versions before continuing.'}
if(-not $hasCertificate){
  Set-VaultSecret 'tls-certificate' $certificate
  Set-VaultSecret 'tls-key' $key
}
Write-Output 'Initial runtime secrets are present. Existing credentials and cookies were preserved.'

