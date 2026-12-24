#requires -Version 7.2
<#+
.SYNOPSIS
    Imports the Software Vendor Inventory consolidation workbook into a durable,
    normalized Software Asset Management (SAM) JSON inventory.

.DESCRIPTION
    The source workbook is intentionally ingested through its Inventory sheet
    without relying on duplicate Excel column names.  It retains every source
    row and creates normalized reference/entity arrays for software products,
    business units, assets, provisional contracts, contract versions, owners,
    consolidation assessments, workflow, procurement evidence, usage metrics,
    and linked SVR requests.

    Custom Security Attribute inventory data is used only to resolve owner and
    requester names to known Entra directory identities.  It is read-only.
    All JSON output is written under Config and is intentionally ignored by Git.
#>

[CmdletBinding()]
param(
    [string]$SourceWorkbookPath,
    [string]$ConfigPath = (Join-Path $PSScriptRoot 'Config\SoftwareAssetManagement.config.json'),
    [string]$OutputPath,
    [switch]$UsePicker,
    [switch]$AsLibrary
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$script:RunStamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$script:ConfigDirectory = Split-Path -Parent $ConfigPath
$script:LogPath = $null

function Get-SamPropertyValue {
    param([Parameter(Mandatory)]$Object, [Parameter(Mandatory)][string]$Name)
    if ($Object -is [System.Collections.IDictionary]) {
        foreach ($key in $Object.Keys) { if ([string]$key -ieq $Name) { return $Object[$key] } }
        return $null
    }
    $property = $Object.PSObject.Properties | Where-Object { $_.Name -ieq $Name } | Select-Object -First 1
    if ($property) { return $property.Value }
    return $null
}

function Resolve-SamPath {
    param([Parameter(Mandatory)][string]$Path, [Parameter(Mandatory)][string]$BasePath)
    $candidate = if ([System.IO.Path]::IsPathRooted($Path)) { $Path } else { Join-Path $BasePath $Path }
    return [System.IO.Path]::GetFullPath($candidate)
}

function ConvertTo-SamText {
    param($Value)
    if ($null -eq $Value) { return '' }
    return ([string]$Value).Trim()
}

function Test-SamPresent {
    param($Value)
    return -not [string]::IsNullOrWhiteSpace((ConvertTo-SamText -Value $Value))
}

function ConvertTo-SamDate {
    param($Value)
    if ($null -eq $Value -or [string]::IsNullOrWhiteSpace([string]$Value) -or [string]$Value -match '^N/?A$') { return $null }
    if ($Value -is [datetime]) { return $Value.Date.ToString('yyyy-MM-dd') }
    if ($Value -is [datetimeoffset]) { return $Value.UtcDateTime.Date.ToString('yyyy-MM-dd') }
    $number = 0.0
    if ($Value -is [double] -or $Value -is [decimal] -or ([double]::TryParse([string]$Value, [ref]$number) -and $number -gt 1000)) {
        try { return [datetime]::FromOADate([double]$Value).Date.ToString('yyyy-MM-dd') } catch { }
    }
    $date = [datetime]::MinValue
    if ([datetime]::TryParse([string]$Value, [Globalization.CultureInfo]::CurrentCulture, [Globalization.DateTimeStyles]::AllowWhiteSpaces, [ref]$date)) { return $date.Date.ToString('yyyy-MM-dd') }
    return $null
}

function ConvertTo-SamDecimal {
    param($Value)
    if ($null -eq $Value -or [string]::IsNullOrWhiteSpace([string]$Value) -or [string]$Value -match '^N/?A$') { return $null }
    $decimalValue = [decimal]0
    if ($Value -is [decimal] -or $Value -is [double] -or $Value -is [int] -or $Value -is [long]) { return [decimal]$Value }
    if ([decimal]::TryParse(([string]$Value -replace ',', ''), [Globalization.NumberStyles]::Number, [Globalization.CultureInfo]::InvariantCulture, [ref]$decimalValue)) { return $decimalValue }
    return $null
}

function ConvertTo-SamKey {
    param([AllowEmptyString()][string]$Value)
    return (($Value.ToLowerInvariant() -replace '[^a-z0-9]+', ' ') -replace '\s+', ' ').Trim()
}

function New-SamStableId {
    param([Parameter(Mandatory)][string]$Prefix, [Parameter(Mandatory)][string]$Seed)
    $bytes = [Text.Encoding]::UTF8.GetBytes($Seed)
    $hash = [Security.Cryptography.SHA256]::HashData($bytes)
    return ($Prefix + '-' + [Convert]::ToHexString($hash).Substring(0, 24).ToLowerInvariant())
}

function Get-SamDefaultConfig {
    param([Parameter(Mandatory)][string]$BasePath)
    $csa = Get-ChildItem -LiteralPath $BasePath -File -Filter 'Entra_CustomSecurityAttributes_UserAttributes_*.json' -ErrorAction SilentlyContinue | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1
    $svr = Get-ChildItem -LiteralPath $BasePath -File -Filter 'Entra_SVR_Requests_*.json' -ErrorAction SilentlyContinue | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1
    $workbook = Get-ChildItem -LiteralPath $BasePath -File -Filter 'Software Vendor Inventory*.xlsx' -ErrorAction SilentlyContinue | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1
    return [pscustomobject][ordered]@{
        SchemaVersion = '1.0'
        SourceWorkbookPath = if ($workbook) { $workbook.Name } else { '' }
        CustomSecurityAttributeInventoryPath = if ($csa) { $csa.Name } else { '' }
        SvrRequestInventoryPath = if ($svr) { $svr.Name } else { '' }
        ActiveInventoryPath = ''
        LastCompletedUtc = ''
    }
}

function Get-SamConfig {
    param([Parameter(Mandatory)][string]$Path)
    $basePath = Split-Path -Parent $Path
    if (-not (Test-Path -LiteralPath $basePath -PathType Container)) { New-Item -ItemType Directory -Path $basePath -Force | Out-Null }
    $defaults = Get-SamDefaultConfig -BasePath $basePath
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $defaults }
    $raw = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json -Depth 30 -ErrorAction Stop
    foreach ($property in $defaults.PSObject.Properties) {
        $value = Get-SamPropertyValue -Object $raw -Name $property.Name
        if ($null -ne $value) { $defaults.$($property.Name) = $value }
    }
    return $defaults
}

function Save-SamConfig {
    param([Parameter(Mandatory)]$Config, [Parameter(Mandatory)][string]$Path)
    $Config | ConvertTo-Json -Depth 30 | Set-Content -LiteralPath $Path -Encoding utf8
}

function Select-SamWorkbook {
    param([Parameter(Mandatory)][string]$InitialDirectory)
    Add-Type -AssemblyName System.Windows.Forms
    $dialog = [System.Windows.Forms.OpenFileDialog]::new()
    $dialog.Title = 'Select Software Vendor Inventory workbook or SVR Jira CSV export'
    $dialog.Filter = 'Software Vendor Inventory workbooks (*.xlsx)|*.xlsx|SVR Jira CSV exports (*.csv)|*.csv|All files (*.*)|*.*'
    if (Test-Path -LiteralPath $InitialDirectory -PathType Container) { $dialog.InitialDirectory = $InitialDirectory }
    if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { return $dialog.FileName }
    return $null
}

function Get-SamDirectoryResolver {
    param([string]$CustomSecurityAttributePath)
    $resolver = [pscustomobject]@{ ByDisplayName = @{}; ByUserPrincipalName = @{}; SourcePath = $CustomSecurityAttributePath; UserCount = 0 }
    if ([string]::IsNullOrWhiteSpace($CustomSecurityAttributePath) -or -not (Test-Path -LiteralPath $CustomSecurityAttributePath -PathType Leaf)) { return $resolver }
    $document = Get-Content -LiteralPath $CustomSecurityAttributePath -Raw | ConvertFrom-Json -Depth 100 -ErrorAction Stop
    foreach ($user in @((Get-SamPropertyValue -Object $document -Name 'Users'))) {
        if (-not $user) { continue }
        $id = ConvertTo-SamText (Get-SamPropertyValue -Object $user -Name 'Id')
        $displayName = ConvertTo-SamText (Get-SamPropertyValue -Object $user -Name 'DisplayName')
        $upn = ConvertTo-SamText (Get-SamPropertyValue -Object $user -Name 'UserPrincipalName')
        if (-not $id -and -not $displayName -and -not $upn) { continue }
        $candidate = [pscustomobject]@{ Id = $id; DisplayName = $displayName; UserPrincipalName = $upn }
        if ($displayName) {
            $key = ConvertTo-SamKey $displayName
            if (-not $resolver.ByDisplayName.ContainsKey($key)) { $resolver.ByDisplayName[$key] = [System.Collections.Generic.List[object]]::new() }
            $resolver.ByDisplayName[$key].Add($candidate)
        }
        if ($upn) { $resolver.ByUserPrincipalName[(ConvertTo-SamKey $upn)] = $candidate }
        $resolver.UserCount++
    }
    return $resolver
}

function Resolve-SamPerson {
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Name, [Parameter(Mandatory)]$Resolver)
    $displayName = ConvertTo-SamText $Name
    if (-not $displayName) { return $null }
    $key = ConvertTo-SamKey $displayName
    $candidate = $null
    $matchStatus = 'NotFound'
    if ($displayName -match '@' -and $Resolver.ByUserPrincipalName.ContainsKey($key)) {
        $candidate = $Resolver.ByUserPrincipalName[$key]; $matchStatus = 'ExactUserPrincipalName'
    } elseif ($Resolver.ByDisplayName.ContainsKey($key)) {
        $matches = @($Resolver.ByDisplayName[$key])
        if ($matches.Count -eq 1) { $candidate = $matches[0]; $matchStatus = 'ExactDisplayName' } else { $matchStatus = 'AmbiguousDisplayName' }
    }
    $personId = if ($candidate -and $candidate.Id) { [string]$candidate.Id } else { New-SamStableId -Prefix 'person' -Seed $key }
    return [pscustomobject]@{ PersonId = $personId; DisplayName = if ($candidate -and $candidate.DisplayName) { $candidate.DisplayName } else { $displayName }; UserPrincipalName = if ($candidate) { $candidate.UserPrincipalName } else { $null }; DirectoryObjectId = if ($candidate) { $candidate.Id } else { $null }; DirectoryMatchStatus = $matchStatus }
}

function Add-SamPeopleAndAssignments {
    param(
        [AllowEmptyString()][string]$Names,
        [Parameter(Mandatory)][string]$Role,
        [Parameter(Mandatory)][string]$SoftwareAssetId,
        [Parameter(Mandatory)]$Resolver,
        [Parameter(Mandatory)][hashtable]$PeopleById,
        [Parameter(Mandatory)][AllowEmptyCollection()][System.Collections.Generic.List[object]]$Assignments
    )
    foreach ($name in @($Names -split ';|\r?\n')) {
        $name = ConvertTo-SamText $name
        if (-not $name) { continue }
        $person = Resolve-SamPerson -Name $name -Resolver $Resolver
        if (-not $person) { continue }
        if (-not $PeopleById.ContainsKey($person.PersonId)) { $PeopleById[$person.PersonId] = $person }
        $Assignments.Add([pscustomobject][ordered]@{ SoftwareAssetId = $SoftwareAssetId; PersonId = $person.PersonId; Role = $Role; IsPrimary = ($Assignments.Count -eq 0); SourceName = (ConvertTo-SamText $name) })
    }
}

function Get-SamWorkbookRows {
    param([Parameter(Mandatory)][string]$Path)
    Import-Module ImportExcel -ErrorAction Stop
    $headerRow = @(Import-Excel -Path $Path -WorksheetName 'Inventory' -NoHeader -StartRow 2 -EndRow 2)
    if ($headerRow.Count -ne 1 -or (ConvertTo-SamText $headerRow[0].P1) -ne 'Vendor Name' -or (ConvertTo-SamText $headerRow[0].P2) -ne 'Business Unit') {
        throw "The Inventory sheet must have the expected row-2 headings, beginning 'Vendor Name' and 'Business Unit'."
    }
    $rows = @(Import-Excel -Path $Path -WorksheetName 'Inventory' -NoHeader -StartRow 3)
    return @($rows | Where-Object { (Test-SamPresent $_.P1) -or (Test-SamPresent $_.P2) })
}

function Get-SamRowValue {
    param([Parameter(Mandatory)]$Row, [Parameter(Mandatory)][int]$Column)
    return (Get-SamPropertyValue -Object $Row -Name ("P{0}" -f $Column))
}

function Import-SvrRequestsCsv {
    param([Parameter(Mandatory)][string]$Path)
    Add-Type -AssemblyName Microsoft.VisualBasic
    $stream = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
    $parser = [Microsoft.VisualBasic.FileIO.TextFieldParser]::new($stream)
    $parser.TextFieldType = [Microsoft.VisualBasic.FileIO.FieldType]::Delimited
    $parser.SetDelimiters(','); $parser.HasFieldsEnclosedInQuotes = $true
    try {
        if ($parser.EndOfData) { return @() }
        $headerCounts = @{}
        $headers = @($parser.ReadFields() | ForEach-Object {
            $header = ([string]$_).Trim()
            if ([string]::IsNullOrWhiteSpace($header)) { $header = "Column$($headerCounts.Count + 1)" }
            if (-not $headerCounts.ContainsKey($header)) { $headerCounts[$header] = 1; $header }
            else { $headerCounts[$header]++; '{0} {1}' -f $header, $headerCounts[$header] }
        })
        $rows = [System.Collections.Generic.List[object]]::new()
        while (-not $parser.EndOfData) {
            $fields = @($parser.ReadFields()); $row = [ordered]@{}
            for ($index = 0; $index -lt $headers.Count; $index++) { $row[$headers[$index]] = if ($index -lt $fields.Count) { $fields[$index] } else { '' } }
            $rows.Add([pscustomobject]$row)
        }
        return $rows.ToArray()
    } finally { $parser.Dispose(); $stream.Dispose() }
}

function Get-SvrCsvValue {
    param($Row, [Parameter(Mandatory)][string[]]$Names)
    foreach ($name in $Names) {
        $matchingProperties = @($Row.PSObject.Properties | Where-Object {
            $_.Name -eq $name -or $_.Name -match ('^{0}\s+\d+$' -f [regex]::Escape($name))
        } | Sort-Object Name)
        foreach ($property in $matchingProperties) {
            if (-not [string]::IsNullOrWhiteSpace([string]$property.Value)) { return ([string]$property.Value).Trim() }
        }
    }
    return ''
}

function Normalize-SvrApplicationName {
    param([string]$Name)
    if ([string]::IsNullOrWhiteSpace($Name)) { return '' }
    return (($Name.ToLowerInvariant() -replace '[^a-z0-9]+', ' ') -replace '\s+', ' ').Trim()
}

function Resolve-SvrDerivedOwner {
    param([string]$AssessmentType, [string]$Reporter, [string]$ApplicationOwner)
    if ($AssessmentType -match '^\s*New\s+Review\s*$') { return [pscustomobject]@{ Owner = $Reporter; OwnerSource = 'Reporter'; OwnerRule = 'New Review -> Reporter' } }
    if ($AssessmentType -match '^\s*Annual\s+(Reinstatement|Reassessment)\s*$') { return [pscustomobject]@{ Owner = $ApplicationOwner; OwnerSource = 'Application Owner'; OwnerRule = 'Annual Reinstatement/Reassessment -> Application Owner' } }
    return [pscustomobject]@{ Owner = ''; OwnerSource = 'Unmapped'; OwnerRule = 'No owner rule configured for this assessment type' }
}

function Test-SvrRequestInventoryShape {
    param([Parameter(Mandatory)]$Document, [Parameter(Mandatory)][string]$Path)
    $rootFields = @('ExportedUtc','TenantCode','SchemaVersion','ArtifactType','SourceCsvFile','SourceFieldHeaders','RecordCount','CompletedRecordCount','Records')
    $missingRootFields = @($rootFields | Where-Object { $Document.PSObject.Properties.Name -notcontains $_ })
    if ($missingRootFields.Count) { throw "The SVR Requests JSON is incompatible. Missing root field(s): $($missingRootFields -join ', '). Path: $Path" }
    $records = @($Document.Records)
    if ($records.Count) {
        $recordFields = @('SvrRequestKey','OfficialApplicationName','NormalizedApplicationName','VendorName','BusinessUnit','AssessmentType','ApplicationOwner','Reporter','Owner','OwnerSource','OwnerRule','Status','SourceFields')
        $missingRecordFields = @($recordFields | Where-Object { $records[0].PSObject.Properties.Name -notcontains $_ })
        if ($missingRecordFields.Count) { throw "The SVR Requests JSON has an incompatible record. Missing field(s): $($missingRecordFields -join ', '). Path: $Path" }
    }
    return $records
}

function Get-SamTenantCode {
    param([Parameter(Mandatory)][string]$ConfigDirectory)
    $tenantCode = 'UnknownTenant'
    $managerConfigPath = Join-Path $ConfigDirectory 'Entra-ProvisioningMappingManager.config.json'
    if (Test-Path -LiteralPath $managerConfigPath -PathType Leaf) {
        try {
            $managerConfig = Get-Content -LiteralPath $managerConfigPath -Raw | ConvertFrom-Json -Depth 30
            $collectorPath = Resolve-SamPath -Path ([string]$managerConfig.CollectorConfigPath) -BasePath $ConfigDirectory
            if (Test-Path -LiteralPath $collectorPath -PathType Leaf) {
                $collectorConfig = Get-Content -LiteralPath $collectorPath -Raw | ConvertFrom-Json -Depth 30
                $tenantCode = ConvertTo-SamText $collectorConfig.Tenant.TenantId
            }
        } catch { }
    }
    return $tenantCode
}

function Save-SamSvrLinks {
    param([Parameter(Mandatory)]$Config, [Parameter(Mandatory)][string]$ConfigurationPath, [Parameter(Mandatory)][string]$SvrPath, [Parameter(Mandatory)][string]$CompletedUtc)
    $configDirectory = Split-Path -Parent $ConfigurationPath
    $Config.SvrRequestInventoryPath = [IO.Path]::GetRelativePath($configDirectory, $SvrPath)
    Save-SamConfig -Config $Config -Path $ConfigurationPath
    $managerConfigPath = Join-Path $configDirectory 'Entra-ProvisioningMappingManager.config.json'
    if (Test-Path -LiteralPath $managerConfigPath -PathType Leaf) {
        $managerConfig = Get-Content -LiteralPath $managerConfigPath -Raw | ConvertFrom-Json -Depth 30
        $managerConfig | Add-Member -NotePropertyName SvrRequestInventoryPath -NotePropertyValue ([IO.Path]::GetRelativePath($configDirectory, $SvrPath)) -Force
        $managerConfig | Add-Member -NotePropertyName SvrRequestInventoryLastCompletedUtc -NotePropertyValue $CompletedUtc -Force
        $managerConfig | ConvertTo-Json -Depth 30 | Set-Content -LiteralPath $managerConfigPath -Encoding utf8
    }
}

function Import-SvrRequestsToSamCatalog {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$SourcePath, [Parameter(Mandatory)]$Config, [Parameter(Mandatory)][string]$ConfigurationPath, [string]$DestinationPath)
    if ([IO.Path]::GetExtension($SourcePath) -ine '.csv') { throw 'An SVR source must be a Jira CSV export. Save the spreadsheet as CSV UTF-8, then rerun.' }
    $sourcePath = (Resolve-Path -LiteralPath $SourcePath -ErrorAction Stop).Path
    $configDirectory = Split-Path -Parent $ConfigurationPath
    $tenantCode = Get-SamTenantCode -ConfigDirectory $configDirectory
    $completedUtc = (Get-Date).ToUniversalTime().ToString('o')
    $sourceFile = Get-Item -LiteralPath $sourcePath
    $timestamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    $destinationPath = if ($DestinationPath) { Resolve-SamPath -Path $DestinationPath -BasePath $configDirectory } else { Join-Path $configDirectory ("Entra_SVR_Requests_{0}_{1}.json" -f $tenantCode, $timestamp) }
    if (-not $destinationPath.StartsWith(([IO.Path]::GetFullPath($configDirectory)), [StringComparison]::OrdinalIgnoreCase)) { throw 'SVR JSON output must remain under the selected Config directory.' }
    if ((Split-Path -Leaf $destinationPath) -notlike 'Entra_SVR_Requests_*.json') { throw 'SVR JSON output must be named Entra_SVR_Requests_<tenant>_<timestamp>.json so source staging can discover it.' }
    Write-Progress -Activity 'Converting SVR Jira export' -Status 'Reading CSV rows' -PercentComplete 0
    $sourceRows = @(Import-SvrRequestsCsv -Path $sourcePath)
    $records = [System.Collections.Generic.List[object]]::new()
    $sourceRowNumber = 0
    foreach ($row in $sourceRows) {
        $sourceRowNumber++
        $percent = [math]::Floor(($sourceRowNumber * 100.0) / [math]::Max($sourceRows.Count, 1))
        Write-Progress -Activity 'Converting SVR Jira export' -Status ("Shaping request {0:n0} of {1:n0}" -f $sourceRowNumber, $sourceRows.Count) -PercentComplete $percent
        $sourceFields = [ordered]@{}
        foreach ($property in $row.PSObject.Properties) { if (-not [string]::IsNullOrWhiteSpace([string]$property.Value)) { $sourceFields[$property.Name] = [string]$property.Value } }
        $vendorName = Get-SvrCsvValue -Row $row -Names @('Custom field (Vendor Name)', 'Vendor Name')
        $businessUnit = Get-SvrCsvValue -Row $row -Names @('Custom field (Business Unit)', 'Business Unit')
        $summary = Get-SvrCsvValue -Row $row -Names @('Summary')
        if ([string]::IsNullOrWhiteSpace($vendorName)) { $vendorName = ($summary -replace '^SVR\s*-\s*', '').Trim() }
        $assessmentType = Get-SvrCsvValue -Row $row -Names @('Custom field (Assessment Type)', 'Assessment Type')
        $applicationOwner = Get-SvrCsvValue -Row $row -Names @('Custom field (Application Owner)', 'Application Owner')
        $reporter = Get-SvrCsvValue -Row $row -Names @('Reporter')
        $derivedOwner = Resolve-SvrDerivedOwner -AssessmentType $assessmentType -Reporter $reporter -ApplicationOwner $applicationOwner
        $records.Add([pscustomobject][ordered]@{
            SourceRowNumber = $sourceRowNumber; SvrRequestKey = Get-SvrCsvValue -Row $row -Names @('Issue key', 'Key'); IssueId = Get-SvrCsvValue -Row $row -Names @('Issue id', 'Id'); IssueType = Get-SvrCsvValue -Row $row -Names @('Issue Type'); ProjectKey = Get-SvrCsvValue -Row $row -Names @('Project key'); ProjectName = Get-SvrCsvValue -Row $row -Names @('Project name'); OfficialApplicationName = $vendorName; NormalizedApplicationName = Normalize-SvrApplicationName -Name $vendorName; VendorName = $vendorName; BusinessUnit = $businessUnit; Summary = $summary; AssessmentType = $assessmentType; ApplicationOwner = $applicationOwner; Reporter = $reporter; ReporterId = Get-SvrCsvValue -Row $row -Names @('Reporter Id'); Assignee = Get-SvrCsvValue -Row $row -Names @('Assignee'); AssigneeId = Get-SvrCsvValue -Row $row -Names @('Assignee Id'); Creator = Get-SvrCsvValue -Row $row -Names @('Creator'); CreatorId = Get-SvrCsvValue -Row $row -Names @('Creator Id'); Owner = $derivedOwner.Owner; OwnerSource = $derivedOwner.OwnerSource; OwnerRule = $derivedOwner.OwnerRule; CreatedDate = Get-SvrCsvValue -Row $row -Names @('Created'); UpdatedDate = Get-SvrCsvValue -Row $row -Names @('Updated'); ResolvedDate = Get-SvrCsvValue -Row $row -Names @('Resolved', 'Resolution Date'); DueDate = Get-SvrCsvValue -Row $row -Names @('Due date', 'Due Date'); Priority = Get-SvrCsvValue -Row $row -Names @('Priority'); Resolution = Get-SvrCsvValue -Row $row -Names @('Resolution'); Labels = Get-SvrCsvValue -Row $row -Names @('Labels'); Description = Get-SvrCsvValue -Row $row -Names @('Description', 'Project description'); Status = Get-SvrCsvValue -Row $row -Names @('Status', 'Issue Status'); SourceFields = [pscustomobject]$sourceFields
        })
    }
    Write-Progress -Activity 'Converting SVR Jira export' -Status 'Validating normalized SVR JSON' -PercentComplete 98
    $document = [pscustomobject][ordered]@{ ExportedUtc = $completedUtc; CompletedUtc = $completedUtc; TenantCode = $tenantCode; SchemaVersion = '1.2'; ArtifactType = 'SvrRequests'; SourceCsvFile = $sourceFile.Name; SourceCsvLastWriteUtc = $sourceFile.LastWriteTimeUtc.ToString('o'); SourceFieldHeaders = if ($sourceRows.Count) { @($sourceRows[0].PSObject.Properties.Name) } else { @() }; OwnerDerivationRules = [pscustomobject]@{ NewReview = 'Reporter'; AnnualReinstatement = 'Application Owner'; AnnualReassessment = 'Application Owner' }; RecordCount = $records.Count; CompletedRecordCount = @($records | Where-Object { $_.Status -eq 'Done' }).Count; Records = $records.ToArray() }
    Test-SvrRequestInventoryShape -Document $document -Path $destinationPath | Out-Null
    Write-SamJsonAtomically -Document $document -Path $destinationPath
    Save-SamSvrLinks -Config $Config -ConfigurationPath $ConfigurationPath -SvrPath $destinationPath -CompletedUtc $completedUtc
    Write-Progress -Activity 'Converting SVR Jira export' -Completed
    Write-Host ("SVR JSON imported: {0} records ({1} completed). {2}" -f $records.Count, $document.CompletedRecordCount, $destinationPath) -ForegroundColor Green
    return $destinationPath
}

function Test-SoftwareAssetManagementInventoryShape {
    param([Parameter(Mandatory)]$Document, [Parameter(Mandatory)][string]$Path)
    $rootFields = @('ExportedUtc','CompletedUtc','SchemaVersion','ArtifactType','SourceWorkbookFile','SourceSheet','RecordCount','LinkedSources','SourceRecords','SoftwareProducts','SoftwareAssets','ContractVersions','People','SvrRequestLinks','DataQuality')
    $missingRootFields = @($rootFields | Where-Object { -not $Document.PSObject.Properties[$_] })
    if ($missingRootFields.Count) { throw "SAM JSON is incompatible. Missing root field(s): $($missingRootFields -join ', '). Path: $Path" }
    if ($Document.ArtifactType -ne 'SoftwareAssetManagementInventory') { throw "SAM JSON has an unexpected ArtifactType '$($Document.ArtifactType)'. Path: $Path" }
    foreach ($linkedSourceName in @('CustomSecurityAttributeInventory','SvrRequestInventory')) {
        $linkedSourceProperty = $Document.LinkedSources.PSObject.Properties[$linkedSourceName]
        if ($null -eq $linkedSourceProperty) { throw "SAM JSON is missing LinkedSources.$linkedSourceName. Path: $Path" }
        $linkedSource = $linkedSourceProperty.Value
        $available = $linkedSource.PSObject.Properties['Available']
        if ($null -eq $available) { throw "SAM JSON is missing LinkedSources.$linkedSourceName.Available. Path: $Path" }
        foreach ($linkedField in @('LinkMethod')) {
            $linkedProperty = $linkedSource.PSObject.Properties[$linkedField]
            if ($null -eq $linkedProperty -or [string]::IsNullOrWhiteSpace([string]$linkedProperty.Value)) { throw "SAM JSON has an incomplete LinkedSources.$linkedSourceName reference; '$linkedField' is empty. Path: $Path" }
        }
        if ([bool]$available.Value) {
            foreach ($linkedField in @('RelativePath','SourceFile')) {
                $linkedProperty = $linkedSource.PSObject.Properties[$linkedField]
                if ($null -eq $linkedProperty -or [string]::IsNullOrWhiteSpace([string]$linkedProperty.Value)) { throw "SAM JSON has an incomplete available LinkedSources.$linkedSourceName reference; '$linkedField' is empty. Path: $Path" }
            }
        }
    }
    $assets = @($Document.SoftwareAssets)
    if ($assets.Count) {
        $fields = @('SoftwareAssetId','SourceRecordId','SoftwareProductId','BusinessUnitId','BusinessUseDescription','SecurityReviewStatus')
        $missingFields = @($fields | Where-Object { -not $assets[0].PSObject.Properties[$_] })
        if ($missingFields.Count) { throw "SAM JSON asset shape is incompatible. Missing field(s): $($missingFields -join ', '). Path: $Path" }
    }
    return $assets
}

function Write-SamJsonAtomically {
    param([Parameter(Mandatory)]$Document, [Parameter(Mandatory)][string]$Path)
    $directory = Split-Path -Parent $Path
    if (-not (Test-Path -LiteralPath $directory -PathType Container)) { New-Item -ItemType Directory -Path $directory -Force | Out-Null }
    $temporaryPath = Join-Path $directory (('.{0}.{1}.tmp' -f (Split-Path -Leaf $Path), [guid]::NewGuid().ToString('N')))
    try {
        $Document | ConvertTo-Json -Depth 100 | Set-Content -LiteralPath $temporaryPath -Encoding utf8
        Move-Item -LiteralPath $temporaryPath -Destination $Path -Force
    } finally {
        if (Test-Path -LiteralPath $temporaryPath -PathType Leaf) { Remove-Item -LiteralPath $temporaryPath -Force }
    }
}

function Import-SoftwareAssetManagementInventory {
    [CmdletBinding()]
    param([string]$SourcePath, [string]$DestinationPath, [string]$ConfigurationPath = $ConfigPath, [switch]$PickSource,
          [object[]]$ContractGroups = @())

    if ($DestinationPath -and -not $PSBoundParameters.ContainsKey('ConfigurationPath')) {
        $destinationFullPath = Resolve-SamPath -Path $DestinationPath -BasePath (Split-Path -Parent $ConfigurationPath)
        $ConfigurationPath = Join-Path (Split-Path -Parent $destinationFullPath) 'SoftwareAssetManagement.config.json'
    }
    if (Test-Path -LiteralPath $ConfigurationPath -PathType Container) {
        $ConfigurationPath = Join-Path ((Resolve-Path -LiteralPath $ConfigurationPath).Path) 'SoftwareAssetManagement.config.json'
    }
    $config = Get-SamConfig -Path $ConfigurationPath
    $configDirectory = Split-Path -Parent $ConfigurationPath
    $sourcePath = if ($SourcePath) { Resolve-SamPath -Path $SourcePath -BasePath $configDirectory } elseif ($config.SourceWorkbookPath) { Resolve-SamPath -Path ([string]$config.SourceWorkbookPath) -BasePath $configDirectory } else { $null }
    if (($PickSource -or -not $sourcePath -or -not (Test-Path -LiteralPath $sourcePath -PathType Leaf))) { $sourcePath = Select-SamWorkbook -InitialDirectory $configDirectory }
    if (-not $sourcePath) { Write-Host 'Software Asset Management import cancelled.' -ForegroundColor Yellow; return $null }
    $sourcePath = (Resolve-Path -LiteralPath $sourcePath -ErrorAction Stop).Path
    if ((Split-Path -Leaf $sourcePath) -match '(?i)svr') {
        return Import-SvrRequestsToSamCatalog -SourcePath $sourcePath -Config $config -ConfigurationPath $ConfigurationPath -DestinationPath $DestinationPath
    }
    if ([IO.Path]::GetExtension($sourcePath) -ne '.xlsx') { throw 'The Software Asset Management source must be an .xlsx workbook.' }
    $csaPath = if ($config.CustomSecurityAttributeInventoryPath) { Resolve-SamPath -Path ([string]$config.CustomSecurityAttributeInventoryPath) -BasePath $configDirectory } else { $null }
    $svrPath = if ($config.SvrRequestInventoryPath) { Resolve-SamPath -Path ([string]$config.SvrRequestInventoryPath) -BasePath $configDirectory } else { $null }
    $tenantCode = Get-SamTenantCode -ConfigDirectory $configDirectory
    # Keep a complete, unique import snapshot for source traceability.  The
    # local config records which one is active; it does not make a later import
    # overwrite the prior workbook-derived inventory.
    $destinationPath = if ($DestinationPath) { Resolve-SamPath -Path $DestinationPath -BasePath $configDirectory } else { Join-Path $configDirectory ("Entra_SoftwareAssetManagementInventory_{0}_{1}.json" -f $tenantCode, (Get-Date -Format 'yyyyMMdd-HHmmss')) }
    if (-not $destinationPath.StartsWith(([IO.Path]::GetFullPath($configDirectory)), [StringComparison]::OrdinalIgnoreCase)) { throw 'SAM JSON output must remain under the secure Config folder.' }

    $exportDirectory = Join-Path $PSScriptRoot 'export'
    if (-not (Test-Path -LiteralPath $exportDirectory -PathType Container)) { New-Item -ItemType Directory -Path $exportDirectory -Force | Out-Null }
    $script:LogPath = Join-Path $exportDirectory ("Entra_SoftwareAssetManagementImport_{0}_{1}.jsonl" -f $tenantCode, $script:RunStamp)
    Write-MaLog -Component 'SoftwareAssetManagementImport' -LogPath $script:LogPath -Message 'Starting duplicate-header-safe Software Asset Management workbook import.' -Data @{ SourceWorkbookPath = $sourcePath; CustomSecurityAttributeInventoryPath = $csaPath; SvrRequestInventoryPath = $svrPath; DestinationPath = $destinationPath }

    $sourceRows = @(Get-SamWorkbookRows -Path $sourcePath)
    $resolver = Get-SamDirectoryResolver -CustomSecurityAttributePath $csaPath
    $svrByApplicationName = @{}
    if ($svrPath -and (Test-Path -LiteralPath $svrPath -PathType Leaf)) {
        try {
            $svrDocument = Get-Content -LiteralPath $svrPath -Raw | ConvertFrom-Json -Depth 100
            foreach ($request in @($svrDocument.Records)) {
                $key = ConvertTo-SamText (Get-SamPropertyValue -Object $request -Name 'NormalizedApplicationName')
                if (-not $key) { $key = ConvertTo-SamKey (ConvertTo-SamText (Get-SamPropertyValue -Object $request -Name 'OfficialApplicationName')) }
                if (-not $key) { continue }
                if (-not $svrByApplicationName.ContainsKey($key)) { $svrByApplicationName[$key] = [System.Collections.Generic.List[object]]::new() }
                $svrByApplicationName[$key].Add($request)
            }
        } catch { Write-MaLog -Level WARN -Component 'SoftwareAssetManagementImport' -LogPath $script:LogPath -Message 'SVR JSON could not be read; import will continue without SVR links.' -Data @{ Path = $svrPath; Error = $_.Exception.Message } }
    }

    $sourceRecords = [System.Collections.Generic.List[object]]::new(); $products = @{}; $businessUnits = @{}; $categories = @{}; $subcategories = @{}; $assets = [System.Collections.Generic.List[object]]::new(); $contracts = [System.Collections.Generic.List[object]]::new(); $contractVersions = [System.Collections.Generic.List[object]]::new(); $assessments = [System.Collections.Generic.List[object]]::new(); $workflows = [System.Collections.Generic.List[object]]::new(); $decisions = [System.Collections.Generic.List[object]]::new(); $procurement = [System.Collections.Generic.List[object]]::new(); $usageMetrics = [System.Collections.Generic.List[object]]::new(); $people = @{}; $assetOwners = [System.Collections.Generic.List[object]]::new(); $svrLinks = [System.Collections.Generic.List[object]]::new()
    $sourceFile = Get-Item -LiteralPath $sourcePath; $sourceFingerprint = (Get-FileHash -LiteralPath $sourcePath -Algorithm SHA256).Hash.ToLowerInvariant()
    for ($index = 0; $index -lt $sourceRows.Count; $index++) {
        $row = $sourceRows[$index]; $sourceRowNumber = $index + 3
        Write-Progress -Activity 'Importing Software Asset Management inventory' -Status ("{0}/{1} ({2}%)" -f ($index + 1), $sourceRows.Count, [math]::Round((($index + 1) * 100.0 / [math]::Max($sourceRows.Count, 1)), 1)) -PercentComplete ([int](($index + 1) * 100 / [math]::Max($sourceRows.Count, 1)))
        $sourceLabel = ConvertTo-SamText (Get-SamRowValue -Row $row -Column 1); $businessUnitName = ConvertTo-SamText (Get-SamRowValue -Row $row -Column 2)
        $sourceRecordId = New-SamStableId -Prefix 'source' -Seed ("{0}|Inventory|{1}" -f $sourceFile.Name, $sourceRowNumber); $productKey = ConvertTo-SamKey $sourceLabel; $productId = New-SamStableId -Prefix 'product' -Seed $productKey; $businessUnitId = New-SamStableId -Prefix 'bu' -Seed (ConvertTo-SamKey $businessUnitName); $assetId = New-SamStableId -Prefix 'asset' -Seed $sourceRecordId
        $categoryName = ConvertTo-SamText (Get-SamRowValue -Row $row -Column 29); $subcategoryName = ConvertTo-SamText (Get-SamRowValue -Row $row -Column 30); $categoryId = if ($categoryName) { New-SamStableId -Prefix 'category' -Seed (ConvertTo-SamKey $categoryName) } else { $null }; $subcategoryId = if ($subcategoryName) { New-SamStableId -Prefix 'subcategory' -Seed ((ConvertTo-SamKey $categoryName) + '|' + (ConvertTo-SamKey $subcategoryName)) } else { $null }
        if (-not $products.ContainsKey($productId)) { $products[$productId] = [pscustomobject][ordered]@{ SoftwareProductId = $productId; CanonicalName = $sourceLabel; SourceLabel = $sourceLabel; Description = ConvertTo-SamText (Get-SamRowValue -Row $row -Column 31); CategoryId = $categoryId; SubcategoryId = $subcategoryId; SupplierResolutionStatus = 'UnverifiedFromSourceLabel' } }
        if (-not $businessUnits.ContainsKey($businessUnitId)) { $businessUnits[$businessUnitId] = [pscustomobject][ordered]@{ BusinessUnitId = $businessUnitId; Name = $businessUnitName; Active = $true } }
        if ($categoryId -and -not $categories.ContainsKey($categoryId)) { $categories[$categoryId] = [pscustomobject][ordered]@{ CategoryId = $categoryId; Name = $categoryName; IsPlaceholder = ($categoryName -match 'Unclassified') } }
        if ($subcategoryId -and -not $subcategories.ContainsKey($subcategoryId)) { $subcategories[$subcategoryId] = [pscustomobject][ordered]@{ SubcategoryId = $subcategoryId; CategoryId = $categoryId; Name = $subcategoryName; IsPlaceholder = ($subcategoryName -in @('(none)','(Unclassified — placeholder, not a real category)')) } }
        $fields = [ordered]@{ VendorName=$sourceLabel; BusinessUnit=$businessUnitName; BusinessOwner=(ConvertTo-SamText (Get-SamRowValue $row 3)); Admin=(ConvertTo-SamText (Get-SamRowValue $row 4)); OverallStatus=(ConvertTo-SamText (Get-SamRowValue $row 5)); BaselineRenewalDate=(ConvertTo-SamDate (Get-SamRowValue $row 7)); BaselineAnnualCost=(ConvertTo-SamDecimal (Get-SamRowValue $row 8)); BaselineCurrency=(ConvertTo-SamText (Get-SamRowValue $row 9)); BaselineContractType=(ConvertTo-SamText (Get-SamRowValue $row 10)); BaselineTerms=(ConvertTo-SamText (Get-SamRowValue $row 11)); ConsolidationProbability=(ConvertTo-SamText (Get-SamRowValue $row 13)); ConsolidationRationale=(ConvertTo-SamText (Get-SamRowValue $row 14)); ConsolidationNotes=(ConvertTo-SamText (Get-SamRowValue $row 15)); ReviewStatus=(ConvertTo-SamText (Get-SamRowValue $row 17)); StatusNotes=(ConvertTo-SamText (Get-SamRowValue $row 18)); LastUpdatedDate=(ConvertTo-SamDate (Get-SamRowValue $row 19)); CurrentAnnualCost=(ConvertTo-SamDecimal (Get-SamRowValue $row 20)); CurrentCurrency=(ConvertTo-SamText (Get-SamRowValue $row 21)); CurrentContractType=(ConvertTo-SamText (Get-SamRowValue $row 22)); CurrentTerms=(ConvertTo-SamText (Get-SamRowValue $row 23)); CurrentRenewalDate=(ConvertTo-SamDate (Get-SamRowValue $row 24)); DecisionDetails=(ConvertTo-SamText (Get-SamRowValue $row 25)); DecisionOwner=(ConvertTo-SamText (Get-SamRowValue $row 26)); DecisionDate=(ConvertTo-SamDate (Get-SamRowValue $row 27)); Category=$categoryName; Subcategory=$subcategoryName; UsageDescription=(ConvertTo-SamText (Get-SamRowValue $row 31)); SecurityVendorReview=(ConvertTo-SamText (Get-SamRowValue $row 32)); Executive=(ConvertTo-SamText (Get-SamRowValue $row 33)); RenewalMaterial=(ConvertTo-SamText (Get-SamRowValue $row 34)); Reseller=(ConvertTo-SamText (Get-SamRowValue $row 35)); RequesterForReq=(ConvertTo-SamText (Get-SamRowValue $row 36)); RequestNumber=(ConvertTo-SamText (Get-SamRowValue $row 37)); CostCenter=(ConvertTo-SamText (Get-SamRowValue $row 38)); JanJul26CostCenterSpend=(ConvertTo-SamDecimal (Get-SamRowValue $row 39)); SeatCount=(ConvertTo-SamDecimal (Get-SamRowValue $row 40)); FY27SoftwareContractAmount=(ConvertTo-SamDecimal (Get-SamRowValue $row 41)); FY27UsageContractAmount=(ConvertTo-SamDecimal (Get-SamRowValue $row 42)); PurchaseOrderNumber=(ConvertTo-SamText (Get-SamRowValue $row 43)) }
        $sourceRecords.Add([pscustomobject][ordered]@{ SourceRecordId=$sourceRecordId; SourceWorkbook=$sourceFile.Name; SourceSheet='Inventory'; SourceRowNumber=$sourceRowNumber; SourceFingerprint=$sourceFingerprint; ImportedUtc=(Get-Date).ToUniversalTime().ToString('o'); SourceFields=[pscustomobject]$fields })
        $assets.Add([pscustomobject][ordered]@{ SoftwareAssetId=$assetId; SourceRecordId=$sourceRecordId; SoftwareProductId=$productId; BusinessUnitId=$businessUnitId; AssetStatus=if ($fields.SecurityVendorReview -eq 'Active') { 'Active' } else { 'Unknown' }; BusinessUseDescription=$fields.UsageDescription; CategoryId=$categoryId; SubcategoryId=$subcategoryId; SecurityReviewStatus=$fields.SecurityVendorReview; SourceLabel=$sourceLabel })
        Add-SamPeopleAndAssignments -Names $fields.BusinessOwner -Role 'BusinessOwner' -SoftwareAssetId $assetId -Resolver $resolver -PeopleById $people -Assignments $assetOwners
        Add-SamPeopleAndAssignments -Names $fields.Admin -Role 'Administrator' -SoftwareAssetId $assetId -Resolver $resolver -PeopleById $people -Assignments $assetOwners
        Add-SamPeopleAndAssignments -Names $fields.Executive -Role 'ExecutiveSponsor' -SoftwareAssetId $assetId -Resolver $resolver -PeopleById $people -Assignments $assetOwners
        $contractId = New-SamStableId -Prefix 'contract' -Seed $sourceRecordId; $contracts.Add([pscustomobject][ordered]@{ ContractId=$contractId; SourceRecordId=$sourceRecordId; SoftwareAssetId=$assetId; ContractReference=$null; SupplierId=$null; ContractLifecycleStatus='ProvisionalSourceRecord'; ResellerName=$fields.Reseller })
        if (Test-SamPresent $fields.BaselineRenewalDate -or $null -ne $fields.BaselineAnnualCost -or (Test-SamPresent $fields.BaselineContractType) -or (Test-SamPresent $fields.BaselineTerms)) { $contractVersions.Add([pscustomobject][ordered]@{ ContractVersionId=(New-SamStableId -Prefix 'contractversion' -Seed ($contractId + '|Baseline')); ContractId=$contractId; VersionStage='Baseline'; AnnualCostAmount=$fields.BaselineAnnualCost; CurrencyCode=$fields.BaselineCurrency; ContractType=$fields.BaselineContractType; TermsNotes=$fields.BaselineTerms; RenewalDate=$fields.BaselineRenewalDate; AsOfDate=$null; IsAuthoritative=$false }) }
        if (Test-SamPresent $fields.CurrentRenewalDate -or $null -ne $fields.CurrentAnnualCost -or (Test-SamPresent $fields.CurrentContractType) -or (Test-SamPresent $fields.CurrentTerms)) { $contractVersions.Add([pscustomobject][ordered]@{ ContractVersionId=(New-SamStableId -Prefix 'contractversion' -Seed ($contractId + '|Current')); ContractId=$contractId; VersionStage='Current'; AnnualCostAmount=$fields.CurrentAnnualCost; CurrencyCode=$fields.CurrentCurrency; ContractType=$fields.CurrentContractType; TermsNotes=$fields.CurrentTerms; RenewalDate=$fields.CurrentRenewalDate; AsOfDate=$fields.LastUpdatedDate; IsAuthoritative=$false }) }
        $assessments.Add([pscustomobject][ordered]@{ AssessmentId=(New-SamStableId -Prefix 'assessment' -Seed $sourceRecordId); SoftwareAssetId=$assetId; Probability=$fields.ConsolidationProbability; Rationale=$fields.ConsolidationRationale; AssessmentNotes=$fields.ConsolidationNotes; AssessedUtc=$null; AssessorPersonId=$null })
        $workflows.Add([pscustomobject][ordered]@{ WorkflowId=(New-SamStableId -Prefix 'workflow' -Seed $sourceRecordId); SoftwareAssetId=$assetId; OverallStatus=$fields.OverallStatus; ReviewStatus=$fields.ReviewStatus; StatusNotes=$fields.StatusNotes; LastUpdatedDate=$fields.LastUpdatedDate; StatusSource='WorkbookInventory' })
        if (Test-SamPresent $fields.DecisionDetails -or Test-SamPresent $fields.DecisionOwner -or Test-SamPresent $fields.DecisionDate) { $owner = Resolve-SamPerson -Name $fields.DecisionOwner -Resolver $resolver; if ($owner -and -not $people.ContainsKey($owner.PersonId)) { $people[$owner.PersonId]=$owner }; $decisions.Add([pscustomobject][ordered]@{ DecisionId=(New-SamStableId -Prefix 'decision' -Seed $sourceRecordId); ContractId=$contractId; DecisionDetails=$fields.DecisionDetails; DecisionOwnerPersonId=if ($owner) { $owner.PersonId } else { $null }; DecisionOwnerSourceName=$fields.DecisionOwner; DecisionDate=$fields.DecisionDate }) }
        if (Test-SamPresent $fields.RequestNumber -or Test-SamPresent $fields.PurchaseOrderNumber -or Test-SamPresent $fields.Reseller -or Test-SamPresent $fields.CostCenter -or Test-SamPresent $fields.RenewalMaterial) { $requester = Resolve-SamPerson -Name $fields.RequesterForReq -Resolver $resolver; if ($requester -and -not $people.ContainsKey($requester.PersonId)) { $people[$requester.PersonId]=$requester }; $procurement.Add([pscustomobject][ordered]@{ ProcurementReferenceId=(New-SamStableId -Prefix 'procurement' -Seed $sourceRecordId); ContractId=$contractId; RequestNumber=$fields.RequestNumber; RequesterPersonId=if ($requester) { $requester.PersonId } else { $null }; RequesterSourceName=$fields.RequesterForReq; PurchaseOrderNumber=$fields.PurchaseOrderNumber; CostCenterCode=$fields.CostCenter; ResellerName=$fields.Reseller; RenewalMaterialReference=$fields.RenewalMaterial }) }
        foreach ($metric in @(@{ Type='CostCenterSpend'; Value=$fields.JanJul26CostCenterSpend; FiscalYear='FY26'; Period='Jan-Jul' }, @{ Type='LicensedSeatCount'; Value=$fields.SeatCount; FiscalYear=$null; Period=$null }, @{ Type='SoftwareContractAmount'; Value=$fields.FY27SoftwareContractAmount; FiscalYear='FY27'; Period=$null }, @{ Type='UsageContractAmount'; Value=$fields.FY27UsageContractAmount; FiscalYear='FY27'; Period=$null })) { if ($null -ne $metric.Value) { $usageMetrics.Add([pscustomobject][ordered]@{ UsageMetricId=(New-SamStableId -Prefix 'metric' -Seed ($sourceRecordId + '|' + $metric.Type)); ContractId=$contractId; SoftwareAssetId=$assetId; MetricType=$metric.Type; MetricValue=[decimal]$metric.Value; CurrencyCode=if ($metric.Type -like '*Amount' -or $metric.Type -eq 'CostCenterSpend') { $fields.CurrentCurrency ?? $fields.BaselineCurrency } else { $null }; FiscalYear=$metric.FiscalYear; Period=$metric.Period; Source='Software Vendor Inventory workbook' }) } }
        $svrKey = ConvertTo-SamKey $sourceLabel; if ($svrKey -and $svrByApplicationName.ContainsKey($svrKey)) { foreach ($request in @($svrByApplicationName[$svrKey])) { $svrLinks.Add([pscustomobject][ordered]@{ SoftwareAssetId=$assetId; SvrRequestKey=(ConvertTo-SamText (Get-SamPropertyValue $request 'SvrRequestKey')); MatchMethod='NormalizedSourceLabelToSvrApplicationName'; MatchConfidence='Candidate'; BusinessUnit=$fields.BusinessUnit }) } }
    }
    Write-Progress -Activity 'Importing Software Asset Management inventory' -Completed
    $completedUtc=(Get-Date).ToUniversalTime().ToString('o'); $resolvedCount=@($people.Values | Where-Object { $_.DirectoryMatchStatus -like 'Exact*' }).Count; $unresolvedCount=@($people.Values | Where-Object { $_.DirectoryMatchStatus -notlike 'Exact*' }).Count
    $document=[pscustomobject][ordered]@{ ExportedUtc=$completedUtc; CompletedUtc=$completedUtc; SchemaVersion='1.0'; ArtifactType='SoftwareAssetManagementInventory'; TenantCode=$tenantCode; SourceWorkbookFile=$sourceFile.Name; SourceWorkbookLastWriteUtc=$sourceFile.LastWriteTimeUtc.ToString('o'); SourceWorkbookSha256=$sourceFingerprint; SourceSheet='Inventory'; SourceHeaderRow=2; SourceRowStart=3; RecordCount=$sourceRecords.Count; LinkedSources=[pscustomobject]@{ CustomSecurityAttributeInventory=[pscustomobject]@{ Available=[bool]$csaPath; RelativePath=if ($csaPath) { [IO.Path]::GetRelativePath($configDirectory,$csaPath) } else { $null }; SourceFile=if ($csaPath) { Split-Path -Leaf $csaPath } else { $null }; LinkMethod='Exact display-name or UPN resolution for business owners, administrators, executives, decision owners, and REQ requesters.'; DirectoryUserCount=$resolver.UserCount }; SvrRequestInventory=[pscustomobject]@{ Available=[bool]$svrPath; RelativePath=if ($svrPath) { [IO.Path]::GetRelativePath($configDirectory,$svrPath) } else { $null }; SourceFile=if ($svrPath) { Split-Path -Leaf $svrPath } else { $null }; LinkMethod='Normalized source Vendor Name/product label to SVR NormalizedApplicationName; candidate links require review.'; CandidateRequestLinkCount=$svrLinks.Count } }; DataQuality=[pscustomobject]@{ SourceRowCount=$sourceRecords.Count; SoftwareProductCount=$products.Count; BusinessUnitCount=$businessUnits.Count; PersonCount=$people.Count; DirectoryResolvedPersonCount=$resolvedCount; DirectoryUnresolvedOrAmbiguousPersonCount=$unresolvedCount; SvrRequestLinkCount=$svrLinks.Count; Notes=@('Vendor Name is retained as an unverified product/service source label. Supplier identity requires separate validation.','Every Inventory row is preserved through SourceRecordId; no source rows are automatically deduplicated.') }; BusinessUnits=@($businessUnits.Values | Sort-Object Name); Categories=@($categories.Values | Sort-Object Name); Subcategories=@($subcategories.Values | Sort-Object CategoryId,Name); SoftwareProducts=@($products.Values | Sort-Object CanonicalName); SourceRecords=$sourceRecords.ToArray(); SoftwareAssets=$assets.ToArray(); Contracts=$contracts.ToArray(); ContractVersions=$contractVersions.ToArray(); ConsolidationAssessments=$assessments.ToArray(); ReviewWorkflows=$workflows.ToArray(); Decisions=$decisions.ToArray(); People=@($people.Values | Sort-Object DisplayName); AssetOwners=$assetOwners.ToArray(); ProcurementReferences=$procurement.ToArray(); UsageMetrics=$usageMetrics.ToArray(); SvrRequestLinks=$svrLinks.ToArray() }
    if ($ContractGroups.Count) {
        . (Join-Path $PSScriptRoot 'scripts/SamContractGrouping.ps1')
        Add-SamGroupedContracts -Document $document -Groups $ContractGroups
    }
    Test-SoftwareAssetManagementInventoryShape -Document $document -Path $destinationPath | Out-Null
    Write-SamJsonAtomically -Document $document -Path $destinationPath
    $config.SourceWorkbookPath=[IO.Path]::GetRelativePath($configDirectory,$sourcePath); $config.CustomSecurityAttributeInventoryPath=if ($csaPath) { [IO.Path]::GetRelativePath($configDirectory,$csaPath) } else { '' }; $config.SvrRequestInventoryPath=if ($svrPath) { [IO.Path]::GetRelativePath($configDirectory,$svrPath) } else { '' }; $config.ActiveInventoryPath=[IO.Path]::GetRelativePath($configDirectory,$destinationPath); $config.LastCompletedUtc=$completedUtc; Save-SamConfig -Config $config -Path $ConfigurationPath
    Write-MaLog -Level SUCCESS -Component 'SoftwareAssetManagementImport' -LogPath $script:LogPath -Message 'Software Asset Management JSON inventory imported and linked.' -Data @{ SourceWorkbookPath=$sourcePath; JsonPath=$destinationPath; SourceRowCount=$sourceRecords.Count; SoftwareProductCount=$products.Count; SoftwareAssetCount=$assets.Count; PersonCount=$people.Count; DirectoryResolvedPersonCount=$resolvedCount; DirectoryUnresolvedOrAmbiguousPersonCount=$unresolvedCount; SvrRequestLinkCount=$svrLinks.Count }
    Write-Host ("SAM JSON imported: {0} source rows, {1} software assets, {2} directory-resolved people, {3} SVR candidate links." -f $sourceRecords.Count,$assets.Count,$resolvedCount,$svrLinks.Count) -ForegroundColor Green
    return $destinationPath
}

if (-not $AsLibrary) {
    Import-Module (Join-Path $PSScriptRoot 'MaDiscovery.psm1') -Force
    $importParameters = @{ SourcePath = $SourceWorkbookPath; DestinationPath = $OutputPath; PickSource = $UsePicker }
    if ($PSBoundParameters.ContainsKey('ConfigPath')) { $importParameters.ConfigurationPath = $ConfigPath }
    Import-SoftwareAssetManagementInventory @importParameters
}
