-- Identity selection is pushed into each branch before detail construction.
CREATE OR REPLACE VIEW platform_entra_applications AS
WITH keys AS NOT MATERIALIZED (
 SELECT 'entra:'||tenant_id||':'||object_id AS id FROM source_application_fields WHERE source_id='enterprise'
 UNION SELECT id FROM it_applications UNION SELECT id FROM platform_entra_reviews
), accepted AS NOT MATERIALIZED (
 SELECT r.*,d.sha256,d.source_completed_at,d.imported_at,d.metadata FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id
 WHERE d.metadata->>'collection_status'='Complete' AND d.metadata->>'collection_contract_version'='2'
), selected AS NOT MATERIALIZED (
 SELECT k.id,e.tenant_id,e.object_id,e.sha256,
 CASE WHEN e.row_id IS NOT NULL THEN
        jsonb_build_object(
            'tenant_id',e.tenant_id,'service_principal_id',e.object_id,
            'app_id',e.data->'AppId','display_name',e.data->'DisplayName',
            'enabled',e.data->'AccountEnabled','service_principal_type',e.data->'ServicePrincipalType',
            'publisher',e.data->'PublisherName','sso_mode',e.data->'PreferredSingleSignOnMode',
            'assignment_required',e.data->'AppRoleAssignmentRequired','owner_count',e.data->'OwnerCount',
            'owner_display_names',coalesce((SELECT jsonb_agg(o->'DisplayName') FROM jsonb_array_elements(coalesce(e.data->'Owners','[]')) o),'[]'),
            'owner_source',e.data->'OwnerSource','created_at',e.data->'CreatedDateTime',
            'last_changed_at',e.data->'LastChangedDateTime','last_accessed_at',a.data->'ThirtyDayLastAccessedDateTime',
            'access_collection_status',a.metadata->'collection_status',
            'direct_user_assignments',p.data#>'{Provisioning,UserDataEnrichment,DirectUserAssignmentCount}',
            'group_assignments',p.data#>'{Provisioning,UserDataEnrichment,GroupAssignmentCount}',
            'effective_user_assignments',p.data#>'{Provisioning,UserDataEnrichment,EffectiveUserAssignmentCount}',
            'sign_in_events_30d',a.data->'ThirtyDayInteractiveSignInCount',
            'provisioning_enabled',p.data#>'{Provisioning,HasProvisioningJob}',
            'provisioning_status',p.data#>'{Provisioning,Status}',
            'provisioning_job_count',p.data#>'{Provisioning,JobCount}',
            'provisioning_jobs',coalesce((SELECT jsonb_agg(jsonb_build_object('id',j->'JobId','template_id',j->'TemplateId','status',j->'Status','schedule_state',j->'ScheduleState','schema_read_failed',j->'SchemaReadFailed')) FROM jsonb_array_elements(coalesce(p.data#>'{Provisioning,Jobs}','[]')) j),'[]'),
            'certificate_count',e.data->'SamlCertificateCount','certificate_earliest_expiry',e.data->'SamlCertificateEarliestExpiryDateTime',
            'certificate_status',e.data->'SamlCertificateStatus','source_completed_at',e.source_completed_at,
            'source_provenance',jsonb_build_object('basis','Accepted Entra collector evidence','enterprise_generation',e.sha256,'enterprise_accepted_at',e.imported_at,'provisioning_generation',p.sha256,'activity_generation',a.sha256,'activity_window_start',a.metadata->'ThirtyDayWindowStartUtc','activity_window_end',a.metadata->'ThirtyDayWindowEndUtc'),
            'warnings',jsonb_build_array('Counts reflect accepted collection generations. Missing evidence remains unknown; technical review decisions are retained separately.')
        )
 END AS live_source,w.source AS workbook_source,w.management AS workbook_management,w.version AS workbook_version,
 w.snapshot_id AS workbook_snapshot,w.tenant_id AS workbook_tenant,w.service_principal_id AS workbook_principal,
 r.source AS review_source,r.management AS review_management,r.version AS review_version,r.source_version,r.snapshot_id AS review_snapshot
 FROM keys k
 LEFT JOIN accepted e ON k.id='entra:'||e.tenant_id||':'||e.object_id AND e.source_id='enterprise' AND e.collection='Resources'
 LEFT JOIN accepted p ON p.source_id='provisioning' AND p.collection='Resources' AND p.tenant_id=e.tenant_id AND p.object_id=e.object_id
 LEFT JOIN accepted a ON a.source_id='access' AND a.collection='Records' AND a.tenant_id=e.tenant_id AND a.object_id=e.object_id
 LEFT JOIN it_applications w ON w.id=k.id LEFT JOIN platform_entra_reviews r ON r.id=k.id
 WHERE e.row_id IS NOT NULL OR w.id IS NOT NULL OR r.id IS NOT NULL
)
SELECT id,coalesce(tenant_id,workbook_tenant,review_source->>'tenant_id') AS tenant_id,
 coalesce(object_id,workbook_principal,review_source->>'service_principal_id') AS service_principal_id,
 coalesce(live_source,workbook_source,review_source) AS source,
 coalesce(review_management,workbook_management,'{"technical_owner":"","review_status":"Unreviewed","criticality":"Unknown","next_review_date":"","notes":"","decision_reason":"","evidence_ref":""}'::jsonb) AS management,
 CASE WHEN review_version IS NOT NULL THEN review_version+greatest(0,coalesce(workbook_version,source_version)-source_version) ELSE coalesce(workbook_version,0::bigint) END AS version,
 coalesce(workbook_version,source_version,0::bigint) AS base_version,
 coalesce(sha256,workbook_snapshot,review_snapshot) AS snapshot_id,
 CASE WHEN live_source IS NOT NULL THEN sha256
  WHEN workbook_source IS NULL OR EXISTS(SELECT 1 FROM source_documents d WHERE d.id='enterprise' AND d.metadata->>'tenant_id'=workbook_tenant AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'collection_contract_version'='2') THEN NULL
  ELSE (SELECT id FROM it_snapshots WHERE tenant_id=workbook_tenant ORDER BY imported_at DESC,id DESC LIMIT 1) END AS latest_snapshot_id
FROM selected;
