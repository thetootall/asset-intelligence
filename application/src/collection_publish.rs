use crate::collection_contract as contract;
use anyhow::Result;
use chrono::Utc;
use serde_json::{json, Value};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

pub fn independent(source: &str) -> bool {
    matches!(
        source,
        "access"
            | "defender_software_evidence"
            | "defender_identity_logons"
            | "defender_identity_queries"
            | "defender_peripherals"
            | "defender_endpoint"
            | "entra_devices"
            | "jamf_devices"
            | "intune_devices"
            | "defender_devices"
    )
}

pub async fn metadata(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    source: &str,
    tenant: &str,
    hash: &str,
) -> Result<()> {
    let mut enterprise_metadata = json!({});
    if source == "enterprise" {
        let path = crate::tenants::staging_root()?
            .join(run.to_string())
            .join("enterprise-enrichment.jsonl");
        let evidence: Value = serde_json::from_slice(&std::fs::read(path)?)?;
        // The registration cursor and its changed observations share the final
        // source transaction. An old staged run can still finish without it.
        if let Some(cursor) = evidence["RegistrationCursor"].as_str() {
            let mut rows = Vec::new();
            let mut ids = Vec::new();
            for (ordinal, registration) in evidence["registrations"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.values())
                .enumerate()
            {
                let id = contract::guid(registration, "id")?;
                rows.push(crate::collection_store::row(
                    &id,
                    "",
                    ordinal as i64,
                    registration,
                ));
                ids.push(id);
            }
            crate::collection_store::put(
                tx,
                run,
                source,
                "ApplicationRegistrations",
                tenant,
                &rows,
            )
            .await?;
            crate::collection_store::retire_missing(
                tx,
                run,
                source,
                "ApplicationRegistrations",
                tenant,
                "",
                &ids,
            )
            .await?;
            enterprise_metadata["ApplicationRegistrationCursor"] = json!(cursor);
        }
        enterprise_metadata["AuditCoverageGap"] = evidence["AuditGap"].clone();
        if !evidence["AuditGap"].is_null() {
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,'enterprise','Coverage gap',$2)"))
                .bind(run).bind(evidence["AuditGap"].to_string()).execute(&mut **tx).await?;
        }

        if let (Some(start), Some(end)) = (
            evidence["AuditWindowStart"].as_str(),
            evidence["AuditWindowEnd"].as_str(),
        ) {
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.coverage(source_id,scope,window_start,window_end,run_id) VALUES('enterprise','audit',$1::text::timestamptz,$2::text::timestamptz,$3) ON CONFLICT DO NOTHING")).bind(start).bind(end).bind(run).execute(&mut **tx).await?;
        }
    }
    let activity = if source == "access" {
        sqlx::query_scalar(&crate::tenants::sql("SELECT publication_metadata FROM collection.batches WHERE run_id=$1 AND source_id='access'")).bind(run).fetch_one(&mut **tx).await?
    } else {
        json!({})
    };
    // Derived evidence is updated with its changed parent, never rebuilt here.
    let mut columns: Vec<String> = Vec::new();
    if source == "users" {
        columns=sqlx::query_scalar(&crate::tenants::sql("SELECT DISTINCT jsonb_array_elements_text(data->'_CustomAttributeNames') FROM source_current_records WHERE source_id='users' AND collection='Users' ORDER BY 1")).fetch_all(&mut **tx).await?;
        let rows: Vec<Value> = columns
            .iter()
            .enumerate()
            .map(|(i, name)| {
                crate::collection_store::row(name, "", i as i64, &json!({"Value":name}))
            })
            .collect();
        crate::collection_store::put(tx, run, source, "AttributeColumns", tenant, &rows).await?;
        crate::collection_store::retire_missing(
            tx,
            run,
            source,
            "AttributeColumns",
            tenant,
            "",
            &columns,
        )
        .await?;
    }
    // Counts advance with each committed statement, including partial publication.
    let mut schemas = vec![
        (contract::collection(source), json!([])),
        ("Metadata", json!([])),
    ];
    if crate::device_inventory::is_source(source) {
        schemas.push((
            "Software",
            json!([
                "SoftwareId",
                "Name",
                "Publisher",
                "Version",
                "InventoryDeviceId",
                "EntraObjectId",
                "EntraDeviceId",
                "DeviceName",
                "SoftwareCollectedAt"
            ]),
        ));
    }
    if crate::device_inventory::is_source(source) {
        for name in crate::software_inventory::COLLECTIONS {
            schemas.push((
                name,
                json!([
                    "id",
                    "product_id",
                    "release_id",
                    "installation_id",
                    "name",
                    "publisher",
                    "version",
                    "platform",
                    "architecture",
                    "source",
                    "device_id",
                    "inventory_id",
                    "kind",
                    "path",
                    "sha1",
                    "sha256",
                    "observed_at",
                    "collected_at",
                    "raw"
                ]),
            ));
        }
    }
    if source == crate::binary_evidence::SOURCE {
        schemas.push((
            "BinaryEvidence",
            json!([
                "DeviceId",
                "FileName",
                "FolderPath",
                "SHA1",
                "SHA256",
                "ProcessVersionInfoProductName",
                "ProcessVersionInfoProductVersion",
                "FirstSeen",
                "LastSeen",
                "ObservationCount",
                "WindowStart",
                "WindowEnd"
            ]),
        ));
    }
    if source == crate::peripherals::SOURCE {
        schemas.push((
            "Peripherals",
            json!([
                "DeviceId",
                "DeviceName",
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
                "Model",
                "Description",
                "SerialNumber",
                "Class",
                "FirstSeen",
                "LastSeen",
                "ObservationCount",
                "WindowStart",
                "WindowEnd"
            ]),
        ));
    }
    if [
        crate::identity_logons::SOURCE,
        crate::identity_logons::QUERIES,
    ]
    .contains(&source)
    {
        let mut fields = crate::identity_logons::COLUMNS.to_vec();
        fields.push("AdditionalFields");
        schemas.push(("IdentityEvents", json!(fields)));
    }
    if source == crate::jamf::SOURCE {
        schemas.push((
            "Resources",
            json!([
                "Id",
                "JamfComputerId",
                "DeviceName",
                "Model",
                "ModelIdentifier",
                "SerialNumber",
                "Managed",
                "PhysicalMemoryInBytes",
                "TotalStorageSpaceInBytes",
                "FreeStorageSpaceInBytes",
                "OsVersion",
                "InventoryReportDate",
                "InitialEntryDate",
                "LastCheckIn",
                "LastContact",
                "FileVaultStatus",
                "BatteryHealth",
                "BatteryChargePercent",
                "BatteryApplicability",
                "EntraDeviceMatch"
            ]),
        ));
    }
    for (name, columns) in schemas {
        sqlx::query(&crate::tenants::sql("INSERT INTO source_collections(source_id,name,count,columns) VALUES($1,$2,0,$3) ON CONFLICT(source_id,name) DO UPDATE SET columns=(SELECT jsonb_agg(value ORDER BY value) FROM (SELECT DISTINCT value FROM jsonb_array_elements(source_collections.columns || EXCLUDED.columns)) fields) WHERE NOT source_collections.columns @> EXCLUDED.columns")).bind(source).bind(name).bind(columns).execute(&mut **tx).await?;
    }
    let counts:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce(jsonb_object_agg(name,count),'{}') FROM source_collections WHERE source_id=$1")).bind(source).fetch_one(&mut **tx).await?;
    let count = counts[contract::collection(source)].as_i64().unwrap_or(0);
    let completed = Utc::now().to_rfc3339();
    let deps: Value = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT dependencies FROM collection.plans WHERE run_id=$1 AND source_id=$2",
    ))
    .bind(run)
    .bind(source)
    .fetch_one(&mut **tx)
    .await?;
    let deferred: Value = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT deferred_parent_ids FROM collection.plans WHERE run_id=$1 AND source_id=$2",
    ))
    .bind(run)
    .bind(source)
    .fetch_one(&mut **tx)
    .await?;
    let deferred_count = deferred.as_array().map_or(0, Vec::len);
    let mut warnings: Vec<String> = if deferred_count == 0 {
        vec![]
    } else {
        vec![format!("{deferred_count} newly discovered service principals await the next enterprise delta; this source is complete within its accepted enterprise prerequisite generation.")]
    };
    // Endpoint partitions contain telemetry, not directory-reference enrichment.
    // Inspecting data->UnresolvedReferences here detoasts every retained day at
    // finalization, even though this adapter never emits that field.
    let mut unresolved: Value = if source == crate::defender::ENDPOINT {
        json!([])
    } else {
        sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce(jsonb_agg(DISTINCT jsonb_build_object('SourceId',r.source_id,'ObjectId',r.object_id,'ObjectName',coalesce(r.data->>'DisplayName',r.object_id)) || issue),'[]') FROM source_current_records r CROSS JOIN LATERAL jsonb_array_elements(coalesce(r.data->'UnresolvedReferences','[]')) issue WHERE r.source_id=$1 AND r.collection=$2")).bind(source).bind(contract::collection(source)).fetch_one(&mut **tx).await?
    };

    if let Some(warnings) = activity["AttributionWarnings"].as_array() {
        unresolved
            .as_array_mut()
            .unwrap()
            .extend(warnings.iter().cloned());
    }
    let unresolved_count = unresolved.as_array().map_or(0, Vec::len);
    sqlx::query(&crate::tenants::sql(
        "UPDATE collection.plans SET unresolved_references=$3 WHERE run_id=$1 AND source_id=$2",
    ))
    .bind(run)
    .bind(source)
    .bind(&unresolved)
    .execute(&mut **tx)
    .await?;
    if unresolved_count > 0 {
        warnings.push(format!("{unresolved_count} unresolved reference or attribution flags: source facts accepted, dependent enrichment remains unknown. Review the flags; the next selected sync refreshes applicable prerequisites."));
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,$2,'Unresolved references',$3)")).bind(run).bind(source).bind(warnings.last().unwrap()).execute(&mut **tx).await?;
    }
    let mut meta = json!({"tenant_id":tenant,"TenantCode":tenant,"SchemaVersion":"3.0","collection_contract_version":contract::VERSION,"CollectionStatus":"Complete","collection_status":"Complete","collection_mode":contract::mode(source),"last_delta_run":run,"source_completed_at":completed,"CompletedUtc":completed,"ExportedUtc":completed,"RecordCount":count,"ResourceCount":count,"DependencyManifest":deps,"CollectionCounts":counts,"FailedApplicationQueryCount":0,"LookupFailureCount":0,"FailureLedgerScope":"All enumerated objects accepted; previous failures superseded","Provenance":"Initial metadata retained separately in source_documents.seed_metadata"});
    meta["UnresolvedReferences"] = unresolved;
    meta["UnresolvedReferenceCount"] = json!(unresolved_count);
    meta["EnrichmentStatus"] = json!(if unresolved_count == 0 {
        "Complete"
    } else {
        "Partial"
    });
    meta.as_object_mut()
        .unwrap()
        .extend(enterprise_metadata.as_object().unwrap().clone());
    if unresolved_count > 0 {
        meta["FailureLedgerScope"]=json!("Source reads accepted; unresolved relationships remain explicitly flagged and are not successful empty enrichment");
    }
    let directory_audit =
        crate::collection_enrichment::directory_audit::publish(tx, run, source).await?;
    if !directory_audit.is_null() {
        meta["DirectoryAuditCoverage"] = directory_audit;
    }
    meta["DeferredParentIds"] = deferred;
    meta["DeferredParentCount"] = json!(deferred_count);
    if deferred_count > 0 {
        meta["FailureLedgerScope"] = json!(
            "All eligible accepted-parent objects processed; late parents explicitly deferred"
        );
    }
    let metric = match source {
        "jamf_devices" => "computer_count",
        "users" => "user_count",
        "groups" => "group_count",
        "assignments" => "assignment_count",
        "packages" => "package_count",
        "governance" => "resource_count",
        "m365" => "m365_report_count",
        "shadow_ai" => "security_bundle_count",
        "entra_soa" | "exchange_soa" => "authority_bundle_count",
        _ => "application_count",
    };
    let mut metrics = json!({metric:count});
    if [
        crate::identity_logons::SOURCE,
        crate::identity_logons::QUERIES,
    ]
    .contains(&source)
    {
        metrics = json!({"normalized_rows":counts["IdentityEvents"]});
        let occurrences:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(coalesce(sum((metadata->>'Occurrences')::numeric),0)) FROM source_interval_index WHERE source_id=$1 AND tenant_id=$2 AND retired_at IS NULL")).bind(source).bind(tenant).fetch_one(&mut **tx).await?;
        metrics["represented_occurrences"] = occurrences.clone();
        meta["IdentityTelemetry"] = json!({"normalized_rows":counts["IdentityEvents"],"represented_occurrences":occurrences,"scope":crate::identity_logons::NOTE});
    }

    if source == "shadow_ai" {
        let security: Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('window_start',data->'WindowStart','window_end',data->'WindowEnd','observed_at',data->'ObservedAt','app_stream_records',jsonb_array_length(data->'Apps'),'endpoint_daily_observations',jsonb_array_length(data->'Endpoint')) FROM source_current_records WHERE source_id='shadow_ai' AND collection='Resources' AND object_id='shadow_ai'")).fetch_one(&mut **tx).await?;
        metrics["app_stream_records"] = security["app_stream_records"].clone();
        metrics["endpoint_daily_observations"] = security["endpoint_daily_observations"].clone();
        meta["SecurityEvidence"] = security;
    }
    if source == "access" {
        let report:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce(sum((data->>'ThirtyDayInteractiveSignInCount')::bigint),0)::bigint FROM source_current_records WHERE source_id='access' AND collection='Records'")).fetch_one(&mut **tx).await?;
        metrics["sign_in_events_30d"] = json!(report);
        meta.as_object_mut()
            .unwrap()
            .extend(activity.as_object().unwrap().clone());
        meta["ReportApplicationThirtyDayInteractiveSignInEventCount"] = json!(report);
    }
    if source == "users" {
        meta["AttributeColumns"] = json!(columns);
        meta["SourceOfAuthorityCollectionStatus"] =
            json!("Not refreshed; historical values retain seed provenance");
    }
    if source == "m365" {
        metrics["m365_user_metrics"] = json!(counts["UserMetrics"].as_i64().unwrap_or(0));
        metrics["m365_subscriptions"] = json!(counts["Subscriptions"].as_i64().unwrap_or(0));
    }
    if ["svr", "sdhc_guests"].contains(&source) {
        let evidence: Value = sqlx::query(&crate::tenants::sql(
            "SELECT coalesce(evidence->$2,evidence) AS evidence FROM jira_run_configs WHERE run_id=$1",
        ))
        .bind(run).bind(source)
        .fetch_one(&mut **tx)
        .await?
        .get("evidence");
        metrics = json!({"request_count":count,"matched_request_count":evidence["matched_count"],"outside_filter_count":evidence["outside_filter_count"],"unavailable_count":evidence["unavailable_count"]});
        meta["Jira"] = evidence;
        warnings.push(if source=="sdhc_guests" {"Requested access dates are ticket evidence, not proof of provisioning/revocation. Unsubmitted, missing or invalid forms remain flagged."} else {"Requests outside the filter or no longer readable are retained and flagged. Name matches are candidates, not approved portfolio relationships."}.into());
    }
    meta["CompleteScope"] = json!(contract::mode(source));
    if source == "packages" {
        meta["PackageCount"] = json!(count);
        meta["ResourceRoleCount"] = json!(counts["ResourceRoles"].as_i64().unwrap_or(0));
        meta["AssignmentPolicyCount"] = json!(counts["AssignmentPolicies"].as_i64().unwrap_or(0));
        metrics["resource_role_count"] = meta["ResourceRoleCount"].clone();
        metrics["assignment_policy_count"] = meta["AssignmentPolicyCount"].clone();
    }
    if source == "provisioning" {
        metrics["provisioning_jobs"] = json!(counts["Jobs"].as_i64().unwrap_or(0));
        meta["ProvisioningEngine"] = json!({"EnrichedUtc":completed,"ApplicationResourceCount":count,"UserDataEnrichment":{"DependencyManifest":deps,"SourceErrors":[],"Status":meta["EnrichmentStatus"],"UnresolvedReferenceCount":unresolved_count}});
    }
    if source == "governance" {
        meta["GovernanceStatus"] = json!(if unresolved_count == 0 {
            "Complete"
        } else {
            "Partial"
        });
        meta["GovernanceCompletedUtc"] = json!(completed);
    }
    sqlx::query(&crate::tenants::sql("UPDATE source_documents SET sha256=$2,source_completed_at=$3,imported_at=now(),metadata=$4 WHERE id=$1")).bind(source).bind(hash).bind(&completed).bind(&meta).execute(&mut **tx).await?;
    sqlx::query(&crate::tenants::sql("UPDATE source_connections SET observation=$2,last_attempt_at=now(),last_success_at=now(),last_error=NULL WHERE id=$1")).bind(source).bind(json!({"sha256":hash,"source_completed_at":completed,"collection_status":"Complete","record_count":count,"metrics":metrics,"warnings":warnings,"mode":contract::mode(source)})).execute(&mut **tx).await?;
    crate::collection_store::put(
        tx,
        run,
        source,
        "Metadata",
        tenant,
        &[crate::collection_store::row("", "", 0, &meta)],
    )
    .await?;
    sqlx::query(&crate::tenants::sql("UPDATE source_collections SET count=1,columns=(SELECT jsonb_agg(key ORDER BY key) FROM jsonb_object_keys($2) key) WHERE source_id=$1 AND name='Metadata'")).bind(source).bind(meta).execute(&mut **tx).await?;
    Ok(())
}
