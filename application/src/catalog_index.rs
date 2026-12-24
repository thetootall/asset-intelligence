//! Shared catalog routing. Raw evidence is fetched only after a source-row page
//! has been selected; unrestricted JSON filtering requires a compact read model.
pub fn entity(source: &str, collection: &str) -> bool {
    if source == crate::jamf::SOURCE && collection == "Software" {
        return true;
    }
    match source {
        "users" => collection == "Users",
        "enterprise" | "provisioning" => collection == "Resources",
        "groups" | "governance" => matches!(collection, "Resources" | "Members"),
        "packages" => collection == "Packages",
        "assignments" => matches!(collection, "Records" | "FailedApplicationQuerySamples"),
        "access" => matches!(collection, "Records" | "DailyActivity"),
        "m365" => matches!(collection, "Resources" | "UserMetrics" | "Subscriptions"),
        "svr" | "sdhc_guests" => collection == "Records",
        "entra_soa" | "exchange_soa" => collection == "Resources",
        "intune_devices" | "defender_devices" | "jamf_devices" => {
            matches!(
                collection,
                "SoftwareReleases" | "SoftwareInstallations" | "SoftwareEvidence"
            )
        }
        _ => false,
    }
}
pub fn relation(source: &str, collection: &str) -> &'static str {
    if [
        crate::identity_logons::SOURCE,
        crate::identity_logons::QUERIES,
    ]
    .contains(&source)
        && collection == "IdentityEvents"
    {
        "(SELECT * FROM source_identity_events WHERE retired_at IS NULL) indexed_records"
    } else if source == "access" && collection == "SignInEvents" {
        "(SELECT 'access'::text source_id,'SignInEvents'::text collection,tenant_id,row_id,row_id ordinal,event_id object_id,app_id parent_id,activity_date,jsonb_build_object('Id',event_id,'Date',activity_date,'UserId',user_id,'CreatedDateTime',occurred_at,'Successful',successful,'ErrorCode',error_code,'DisplayName',display_name,'UserDisplayName',display_name,'UserPrincipalName',upn,'AppDisplayName',application_name,'AppId',app_id) data FROM source_signin_events) indexed_records"
    } else if matches!(
        source,
        "defender_peripherals" | "defender_software_evidence"
    ) && matches!(collection, "Peripherals" | "BinaryEvidence")
    {
        "(SELECT s.source_id,s.collection,s.tenant_id,c.row_id,r.ordinal,r.object_id,r.parent_id,s.data||jsonb_build_object('FirstSeen',c.first_seen,'LastSeen',c.last_seen,'ObservationCount',c.event_count) data FROM source_hardware_summaries s JOIN source_hardware_contributions c ON c.summary_id=s.id AND c.active JOIN source_current_records r ON r.row_id=c.row_id) indexed_records"
    } else if matches!(
        source,
        "entra_devices" | "intune_devices" | "defender_devices" | "jamf_devices"
    ) && collection == "Resources"
    {
        "(SELECT source_id,collection,tenant_id,row_id,row_id ordinal,object_id,''::text parent_id,data FROM source_device_profiles WHERE retired_at IS NULL) indexed_records"
    } else if entity(source, collection) {
        "source_entity_current"
    } else {
        "source_current_records"
    }
}
pub fn require_index(source: &str, collection: &str, filtering: bool) -> crate::ApiResult<()> {
    if filtering && relation(source, collection) == "source_current_records" {
        return Err(crate::invalid("Filtering this raw evidence collection requires an indexed report. Use the endpoint or activity report, or browse source rows and open an individual record."));
    }
    Ok(())
}
pub fn fields(source: &str, collection: &str, fields: &[&str]) -> crate::ApiResult<()> {
    for field in fields.iter().filter(|v| !v.is_empty()) {
        let supported =
            if source == crate::jamf::SOURCE && collection == "Resources" && *field == "Storage" {
                false
            } else if [
                crate::identity_logons::SOURCE,
                crate::identity_logons::QUERIES,
            ]
            .contains(&source)
            {
                crate::identity_logons::COLUMNS.contains(field)
            } else if source == "access" && collection == "SignInEvents" {
                [
                    "Id",
                    "Date",
                    "UserId",
                    "CreatedDateTime",
                    "Successful",
                    "ErrorCode",
                    "DisplayName",
                    "UserDisplayName",
                    "UserPrincipalName",
                    "AppDisplayName",
                    "AppId",
                ]
                .contains(field)
            } else if matches!(
                source,
                "defender_peripherals" | "defender_software_evidence"
            ) {
                [
                    "DeviceId",
                    "PeripheralId",
                    "MediaName",
                    "VendorIds",
                    "VendorId",
                    "ProductId",
                    "Manufacturer",
                    "BusType",
                    "ClassGuid",
                    "ActionType",
                    "PayloadHash",
                    "ObservationCount",
                    "Model",
                    "SerialNumber",
                    "Class",
                    "Description",
                    "FileName",
                    "FolderPath",
                    "SHA1",
                    "SHA256",
                    "ProcessVersionInfoCompanyName",
                    "ProcessVersionInfoProductVersion",
                    "ProcessVersionInfoFileVersion",
                    "FirstSeen",
                    "LastSeen",
                ]
                .contains(field)
            } else {
                ![
                    "Members",
                    "DailyActivity",
                    "UserActivity",
                    "InstalledSoftware",
                    "SoftwareInventory",
                    "Endpoint",
                    "raw",
                    "Raw",
                    "native",
                    "Native",
                    "SourceFields",
                    "Provisioning",
                ]
                .contains(field)
            };
        if !supported {
            return Err(crate::invalid(&format!("{field} is available in source detail and export, but is not an indexed search field.")));
        }
    }
    Ok(())
}

pub fn searchable_columns(
    source: &str,
    collection: &str,
    columns: &serde_json::Value,
) -> Vec<String> {
    if source != "onprem_ad" && relation(source, collection) == "source_current_records" {
        return vec![];
    }
    columns
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .filter(|field| source == "onprem_ad" || fields(source, collection, &[field]).is_ok())
        .map(str::to_owned)
        .collect()
}
