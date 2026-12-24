-- Retain historical evidence; only repair current application visibility.
CREATE OR REPLACE VIEW platform_entra_applications AS
WITH accepted AS (
    SELECT r.*, d.sha256, d.source_completed_at, d.imported_at, d.metadata
    FROM source_current_records r JOIN source_documents d ON d.id=r.source_id
    WHERE d.metadata->>'collection_status'='Complete'
      AND d.metadata->>'collection_contract_version'='2'
      AND ((r.source_id IN ('enterprise','provisioning') AND r.collection='Resources')
        OR (r.source_id='access' AND r.collection='Records'))
), live AS (
    SELECT 'entra:'||e.tenant_id||':'||e.object_id AS id, e.tenant_id,
        e.object_id AS service_principal_id, e.sha256 AS snapshot_id,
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
        ) AS source
    FROM accepted e
    LEFT JOIN accepted p ON p.source_id='provisioning' AND p.collection='Resources' AND p.tenant_id=e.tenant_id AND p.object_id=e.object_id
    LEFT JOIN accepted a ON a.source_id='access' AND a.collection='Records' AND a.tenant_id=e.tenant_id AND a.object_id=e.object_id
    WHERE e.source_id='enterprise' AND e.collection='Resources'
), combined AS (
    SELECT coalesce(l.id,w.id) AS id, coalesce(l.tenant_id,w.tenant_id) AS tenant_id,
        coalesce(l.service_principal_id,w.service_principal_id) AS service_principal_id,
        coalesce(l.source,w.source) AS source, w.management, w.version,
        coalesce(l.snapshot_id,w.snapshot_id) AS snapshot_id,
        CASE WHEN l.id IS NOT NULL THEN l.snapshot_id
          WHEN EXISTS(SELECT 1 FROM source_documents d WHERE d.id='enterprise' AND d.metadata->>'tenant_id'=w.tenant_id AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'collection_contract_version'='2') THEN NULL
          ELSE (SELECT id FROM it_snapshots WHERE tenant_id=w.tenant_id ORDER BY imported_at DESC,id DESC LIMIT 1)
        END AS latest_snapshot_id
    FROM live l FULL OUTER JOIN it_applications w ON w.id=l.id
)
SELECT coalesce(c.id,r.id) AS id,coalesce(c.tenant_id,r.source->>'tenant_id') AS tenant_id,
    coalesce(c.service_principal_id,r.source->>'service_principal_id') AS service_principal_id,coalesce(c.source,r.source) AS source,
    coalesce(r.management,c.management,'{"technical_owner":"","review_status":"Unreviewed","criticality":"Unknown","next_review_date":"","notes":"","decision_reason":"","evidence_ref":""}'::jsonb) AS management,
    CASE WHEN r.id IS NOT NULL THEN r.version + greatest(0,coalesce(c.version,r.source_version)-r.source_version) ELSE coalesce(c.version,0::bigint) END AS version,
    coalesce(c.version,r.source_version,0::bigint) AS base_version,
    coalesce(c.snapshot_id,r.snapshot_id) AS snapshot_id,c.latest_snapshot_id
FROM combined c FULL OUTER JOIN platform_entra_reviews r ON r.id=c.id;

DO $migration$ DECLARE t record; definition text; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_platform_entra_applications')) IS NOT NULL THEN
   definition := pg_get_viewdef(format('public.%I',t.prefix || '_platform_entra_applications')::regclass,true);
   definition := replace(definition, t.prefix || '_source_records', t.prefix || '_source_current_records');
   EXECUTE format('CREATE OR REPLACE VIEW public.%I AS %s',t.prefix || '_platform_entra_applications',definition);
  END IF;
 END LOOP;
END $migration$;
