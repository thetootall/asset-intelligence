#requires -Version 7.2
# Internal adapter: reuse the existing SAM shaper with in-memory canonical columns.
# Called only with the selected rows after their blocking checks pass.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$PlanPath, [Parameter(Mandatory)][string]$StageDirectory)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$qualityPlan = Get-Content -LiteralPath $PlanPath -Raw | ConvertFrom-Json -Depth 100
$qualityStage = [IO.Path]::GetFullPath($StageDirectory)
$repoRoot = Split-Path -Parent $PSScriptRoot
. (Join-Path $repoRoot 'Import-SoftwareAssetManagementInventory.ps1') -AsLibrary
# All overrides are isolated to this short-lived child PowerShell process.
$script:qualityRows = @($qualityPlan.Rows | ForEach-Object {
    $item = [ordered]@{}
    $fields = @('VendorName','BusinessUnit','BusinessOwner','Admin','OverallStatus',$null,'BaselineRenewalDate','BaselineAnnualCost','BaselineCurrency','BaselineContractType','BaselineTerms',$null,'ConsolidationProbability','ConsolidationRationale','ConsolidationNotes',$null,'ReviewStatus','StatusNotes','LastUpdatedDate','CurrentAnnualCost','CurrentCurrency','CurrentContractType','CurrentTerms','CurrentRenewalDate','DecisionDetails','DecisionOwner','DecisionDate',$null,'Category','Subcategory','UsageDescription','SecurityVendorReview','Executive','RenewalMaterial','Reseller','RequesterForReq','RequestNumber','CostCenter','JanJul26CostCenterSpend','SeatCount','FY27SoftwareContractAmount','FY27UsageContractAmount','PurchaseOrderNumber')
    for ($i=0; $i -lt $fields.Count; $i++) { $item['P' + ($i + 1)] = if ($fields[$i]) { $_.Values.($fields[$i]) } else { $null } }
    [pscustomobject]$item
})
function Get-SamWorkbookRows { param([string]$Path) return $script:qualityRows }
function Write-MaLog { param($Level,$Component,$LogPath,$Message,$Data) }
# Invariant ISO parsing avoids dependence on the operator's locale.
function ConvertTo-SamDate { param($Value) if ($null -eq $Value -or [string]::IsNullOrWhiteSpace([string]$Value)) { return $null }; return [datetime]::ParseExact([string]$Value,'yyyy-MM-dd',[Globalization.CultureInfo]::InvariantCulture).ToString('yyyy-MM-dd') }
# Double-to-decimal casts round to 15 significant digits. Parse the round-trip
# representation so normalized amounts survive shaping without silent rounding.
function ConvertTo-SamDecimal {
    param($Value)
    if ($null -eq $Value) { return $null }
    $numberText = if ($Value -is [double]) { $Value.ToString('R', [Globalization.CultureInfo]::InvariantCulture) } else { [string]$Value }
    return [decimal]::Parse($numberText, [Globalization.NumberStyles]::Float, [Globalization.CultureInfo]::InvariantCulture)
}
$localConfig = Join-Path $qualityStage 'SoftwareAssetManagement.config.json'
@{ SchemaVersion='1.0'; SourceWorkbookPath=''; CustomSecurityAttributeInventoryPath=''; SvrRequestInventoryPath=''; ActiveInventoryPath=''; LastCompletedUtc='' } | ConvertTo-Json | Set-Content -LiteralPath $localConfig -Encoding utf8
$groups = @(
    for ($index = 0; $index -lt $qualityPlan.Rows.Count; $index++) {
        $groupProperty = $qualityPlan.Rows[$index].PSObject.Properties['ContractGroup']
        if ($null -ne $groupProperty) {
            [pscustomobject]@{ SourceRowNumber=($index + 3); Assessment=$groupProperty.Value }
        }
    }
)
Import-SoftwareAssetManagementInventory -SourcePath $qualityPlan.Workbook -ConfigurationPath $localConfig -DestinationPath (Join-Path $qualityStage 'shaped.json') -ContractGroups $groups | Out-Null
