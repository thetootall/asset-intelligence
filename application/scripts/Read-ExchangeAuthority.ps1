# Fixed collector subprocess. Input arrives on stdin; never persist or print the token.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$WarningPreference = 'SilentlyContinue'
$InformationPreference = 'SilentlyContinue'
Set-StrictMode -Version Latest
$connected = $false
$failure = 'InvalidInput'
try {
    $request = [Console]::In.ReadToEnd() | ConvertFrom-Json
    if ([string]::IsNullOrWhiteSpace($request.access_token) -or $request.organization -notmatch '^[a-zA-Z0-9.-]+\.onmicrosoft\.com$') { throw 'Invalid Exchange reader input' }
    # Execute only the read operation from the job's validated JSON recipe.
    $operation = $request.operation
    if ($operation.command -ne 'Get-Mailbox' -or @($operation.parameters.PSObject.Properties).Count -ne 1 -or $operation.parameters.ResultSize -ne 'Unlimited') { throw 'Unsupported Exchange request recipe' }
    $parameters = @{ResultSize=$operation.parameters.ResultSize; ErrorAction='Stop'}
    $failure = 'ModuleUnavailable'
    Import-Module ExchangeOnlineManagement -RequiredVersion 3.10.1 -ErrorAction Stop
    $failure = 'ConnectionFailed'
    Connect-ExchangeOnline -AccessToken $request.access_token -Organization $request.organization -ShowBanner:$false -CommandName Get-Mailbox -SkipLoadingFormatData -ErrorAction Stop | Out-Null
    $connected = $true
    $failure = 'MailboxReadFailed'
    $mailboxes = @(& $operation.command @parameters)
    $unlinked = 0
    $rows = @(foreach ($mailbox in $mailboxes) {
        # Some Exchange system/legacy recipients have no Entra identity. They
        # cannot be joined, and must be counted separately rather than invented.
        if ([string]::IsNullOrWhiteSpace($mailbox.ExternalDirectoryObjectId)) { $unlinked++; continue }
        # Missing properties must fail under StrictMode, never become false.
        $failure = 'AuthorityFieldMissing'
        if ($mailbox.IsExchangeCloudManaged -isnot [bool]) { throw 'Exchange authority missing' }
        $failure = 'DirectoryIdInvalid'
        [pscustomobject]@{ ExternalDirectoryObjectId = [guid]::Parse($mailbox.ExternalDirectoryObjectId).ToString(); IsExchangeCloudManaged = $mailbox.IsExchangeCloudManaged }
    })
    [Console]::Out.Write((ConvertTo-Json -InputObject @{Mailboxes=$rows; MailboxCount=$mailboxes.Count; UnlinkedMailboxCount=$unlinked} -Depth 4 -Compress))
} catch {
    # Only a fixed stage code crosses this boundary; module errors may contain tokens.
    [Console]::Out.Write((ConvertTo-Json -InputObject @{Error=$failure} -Compress))
    exit 1
} finally {
    if ($connected) { Disconnect-ExchangeOnline -Confirm:$false -ErrorAction SilentlyContinue *> $null }
}
