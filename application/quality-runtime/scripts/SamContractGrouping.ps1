# Ingestion helper: expand checked contract groups beneath their single parent.
function Add-SamGroupedContracts {
    [CmdletBinding()]
    param([Parameter(Mandatory)]$Document, [object[]]$Groups = @())
    $seenParents = [Collections.Generic.HashSet[int]]::new()
    $additionalRows = 0
    foreach ($group in $Groups) {
        $slot = [int]$group.SourceRowNumber
        if (-not $seenParents.Add($slot)) { throw 'Repeated contract-group parent.' }
        $records = @($Document.SourceRecords | Where-Object SourceRowNumber -eq $slot)
        if ($records.Count -ne 1) { throw 'Contract group must select exactly one source parent.' }
        $record = $records[0]
        $assets = @($Document.SoftwareAssets | Where-Object SourceRecordId -eq $record.SourceRecordId)
        if ($assets.Count -ne 1) { throw 'Contract group must select exactly one asset.' }
        $asset = $assets[0]
        if ($null -ne $record.SourceFields.BaselineAnnualCost -or $null -ne $record.SourceFields.CurrentAnnualCost) { throw 'Grouped parent must not select or aggregate a contract amount.' }
        $assessment = $group.Assessment
        $members = @($assessment.Contracts)
        if ($members.Count -lt 2 -or $assessment.ReferenceBasis -notin @('WssContractId','PurchaseOrder')) { throw 'Invalid contract group.' }
        $additionalRows += $members.Count - 1
        $seenReferences = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        $entries = [Collections.Generic.List[object]]::new()
        $newContracts = [Collections.Generic.List[object]]::new()
        $newVersions = [Collections.Generic.List[object]]::new()
        foreach ($member in $members) {
            $values = $member.Values
            if ($values.VendorName -ine $record.SourceFields.VendorName -or $values.BusinessUnit -ine $record.SourceFields.BusinessUnit) { throw 'Contract group crosses application/business-unit boundaries.' }
            if ($values.ContractStartDate -ne $member.Start -or $values.ContractEndDate -ne $member.End) { throw 'Contract period evidence is inconsistent.' }
            $reference = [string]$member.($assessment.ReferenceBasis)
            if ([string]::IsNullOrWhiteSpace($reference) -or -not $seenReferences.Add($reference)) { throw 'Contract references must be present and distinct.' }
            $start = [datetime]::ParseExact([string]$member.Start, 'yyyy-MM-dd', [Globalization.CultureInfo]::InvariantCulture)
            $end = [datetime]::ParseExact([string]$member.End, 'yyyy-MM-dd', [Globalization.CultureInfo]::InvariantCulture)
            if ($start -gt $end) { throw 'Contract start is after its end.' }
            $seed = ConvertTo-Json -Compress -InputObject @('contract-group-v1', ([string]$values.VendorName).Trim().ToLowerInvariant(), ([string]$values.BusinessUnit).Trim().ToLowerInvariant(), $assessment.ReferenceBasis, $reference.Trim().ToLowerInvariant())
            $contractId = New-SamStableId -Prefix 'contract' -Seed $seed
            $contract = [pscustomobject][ordered]@{
                ContractId=$contractId; SourceRecordId=$record.SourceRecordId; SoftwareAssetId=$asset.SoftwareAssetId
                ContractReference=$reference; ReferenceType=$assessment.ReferenceBasis
                PurchaseOrderNumber=$member.PurchaseOrder; StartDate=$member.Start; EndDate=$member.End
                WorkbookSourceRowNumber=$member.WorkbookRow; ContractLifecycleStatus='SourceEvidence'
                SupplierId=$null; ResellerName=$values.Reseller
            }
            $versions = [Collections.Generic.List[object]]::new()
            foreach ($period in @('Baseline','Current')) {
                $version = [pscustomobject][ordered]@{
                    ContractVersionId=(New-SamStableId -Prefix 'contractversion' -Seed ($contractId + '|' + $period))
                    ContractId=$contractId; VersionStage=$period
                    AnnualCostAmount=(ConvertTo-SamDecimal $values.($period + 'AnnualCost'))
                    CurrencyCode=$values.($period + 'Currency'); ContractType=$values.($period + 'ContractType')
                    TermsNotes=$values.($period + 'Terms'); RenewalDate=$values.($period + 'RenewalDate')
                    AsOfDate=$values.LastUpdatedDate; IsAuthoritative=$false
                }
                $versions.Add($version); $newVersions.Add($version)
            }
            $newContracts.Add($contract)
            $entries.Add([pscustomobject]@{ WorkbookRow=$member.WorkbookRow; Contract=$contract; Versions=$versions.ToArray(); Evidence=$member })
        }
        # Remove only the provisional contract generated for this neutral parent.
        $oldIds = @($Document.Contracts | Where-Object SoftwareAssetId -eq $asset.SoftwareAssetId | ForEach-Object ContractId)
        $Document.Contracts = @($Document.Contracts | Where-Object SoftwareAssetId -ne $asset.SoftwareAssetId) + $newContracts.ToArray()
        $Document.ContractVersions = @($Document.ContractVersions | Where-Object { $_.ContractId -notin $oldIds }) + $newVersions.ToArray()
        # Contract-specific procurement and decisions remain in each complete Evidence.Values.
        $Document.ProcurementReferences = @($Document.ProcurementReferences | Where-Object { $_.ContractId -notin $oldIds })
        $Document.Decisions = @($Document.Decisions | Where-Object { $_.ContractId -notin $oldIds })
        $record.SourceFields | Add-Member -NotePropertyName WorkbookContracts -NotePropertyValue $entries.ToArray() -Force
    }
    if ($Groups.Count) {
        $Document.DataQuality | Add-Member -NotePropertyName SourceWorkbookRowCount -NotePropertyValue ($Document.RecordCount + $additionalRows) -Force
        $Document.DataQuality.Notes = @($Document.DataQuality.Notes | Where-Object { $_ -notlike 'Every Inventory row*' }) + @('Explicit grouping creates one portfolio parent per application/business unit. Every grouped workbook row is retained in SourceFields.WorkbookContracts; amounts are not summed.')
    }
}
