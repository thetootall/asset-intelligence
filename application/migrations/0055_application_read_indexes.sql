-- Flat, current application fields used for selection; detail JSON is fetched only after paging.
CREATE FUNCTION public.application_fields(source text,body jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT CASE source
 WHEN 'enterprise' THEN jsonb_build_object('display_name',body->'DisplayName','app_id',body->'AppId',
  'enabled',body->'AccountEnabled','publisher',body->'PublisherName','sso_mode',body->'PreferredSingleSignOnMode',
  'owner_count',body->'OwnerCount','certificate_earliest_expiry',body->'SamlCertificateEarliestExpiryDateTime',
  'microsoft_first_party',coalesce(lower(body->>'PublisherName') LIKE '%microsoft%',false) OR body->>'AppOwnerOrganizationId'='f8cdef31-a31e-4b4a-93e4-5f571e91255a',
  'owner_search',coalesce((SELECT string_agg(o->>'DisplayName',' ') FROM jsonb_array_elements(coalesce(body->'Owners','[]')) o),''))
 WHEN 'provisioning' THEN jsonb_build_object('effective_user_assignments',body#>'{Provisioning,UserDataEnrichment,EffectiveUserAssignmentCount}',
  'provisioning_status',body#>'{Provisioning,Status}','provisioning_enabled',body#>'{Provisioning,HasProvisioningJob}',
  'provisioning_job_count',body#>'{Provisioning,JobCount}')
 ELSE '{}'::jsonb END
$fn$;
CREATE FUNCTION public.maintain_application_fields() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_entity_profiles')); BEGIN
 IF (TG_OP='DELETE' OR NEW.source_id NOT IN ('enterprise','provisioning','access') OR NEW.collection NOT IN ('Resources','Records'))
 AND (TG_OP='INSERT' OR OLD.source_id NOT IN ('enterprise','provisioning','access') OR OLD.collection NOT IN ('Resources','Records')) THEN RETURN NULL; END IF;
 IF TG_OP<>'INSERT' THEN
  EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_application_fields') USING OLD.row_id;
 END IF;
 IF TG_OP<>'DELETE' AND NEW.retired_at IS NULL AND NEW.source_id IN ('enterprise','provisioning','access')
 AND ((NEW.source_id IN ('enterprise','provisioning') AND NEW.collection='Resources') OR (NEW.source_id='access' AND NEW.collection='Records')) THEN
  EXECUTE format('INSERT INTO %I.%I VALUES($1,$2,$3,$4,$5)',TG_TABLE_SCHEMA,p||'source_application_fields')
   USING NEW.row_id,NEW.source_id,NEW.tenant_id,NEW.object_id,public.application_fields(NEW.source_id,NEW.data);
 END IF;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.asset_application_edges(source jsonb,management jsonb)
 RETURNS TABLE(tenant_id text,service_principal_id text,name text,mapping_status text) LANGUAGE sql IMMUTABLE AS $fn$
 SELECT DISTINCT lower(source->>'tenant'),lower(id),coalesce(nullif(management->>'name',''),source->>'name',''),
 CASE WHEN management->>'mapping_status'='Accepted' THEN 'Accepted' ELSE 'Candidate' END
 FROM jsonb_array_elements_text(CASE
 WHEN management->>'mapping_status' IN ('Rejected','Not applicable') THEN '[]'::jsonb
 WHEN management->>'mapping_status'='Accepted' OR jsonb_array_length(coalesce(management->'service_principal_ids','[]'))>0 THEN coalesce(management->'service_principal_ids','[]')
 ELSE coalesce(source->'service_principal_ids','[]') END) id WHERE coalesce(source->>'tenant','')<>''
$fn$;
CREATE FUNCTION public.maintain_asset_application_links() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('assets')); BEGIN
 IF TG_OP<>'INSERT' THEN
  EXECUTE format('DELETE FROM %I.%I WHERE asset_id=$1',TG_TABLE_SCHEMA,p||'asset_application_links') USING OLD.id;
 END IF;
 IF TG_OP<>'DELETE' THEN
  EXECUTE format('INSERT INTO %I.%I SELECT $1,e.* FROM public.asset_application_edges($2,$3) e',TG_TABLE_SCHEMA,p||'asset_application_links') USING NEW.id,NEW.source,NEW.management;
 END IF;
 RETURN NULL;
END $fn$;

CREATE TABLE source_application_fields(
 row_id bigint PRIMARY KEY REFERENCES source_entity_profiles(row_id) ON DELETE CASCADE,
 source_id text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,data jsonb NOT NULL);
CREATE INDEX source_application_identity_idx ON source_application_fields(source_id,tenant_id,object_id);
CREATE INDEX source_application_name_idx ON source_application_fields(source_id,lower(data->>'display_name'),object_id);
CREATE INDEX source_application_key_idx ON source_application_fields(('entra:'||tenant_id||':'||object_id)) WHERE source_id='enterprise';
CREATE INDEX source_entity_entra_key_idx ON source_entity_profiles(('entra:'||tenant_id||':'||object_id)) WHERE retired_at IS NULL AND source_id='enterprise' AND collection='Resources';
INSERT INTO source_application_fields SELECT row_id,source_id,tenant_id,object_id,public.application_fields(source_id,data)
 FROM source_entity_profiles WHERE retired_at IS NULL AND
 ((source_id IN ('enterprise','provisioning') AND collection='Resources') OR (source_id='access' AND collection='Records'));
CREATE TRIGGER application_fields AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_application_fields();
CREATE TABLE asset_application_links(asset_id text NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
 tenant_id text NOT NULL,service_principal_id text NOT NULL,name text NOT NULL,mapping_status text NOT NULL,
 PRIMARY KEY(asset_id,tenant_id,service_principal_id));
CREATE INDEX asset_application_identity_idx ON asset_application_links(tenant_id,service_principal_id,asset_id);
INSERT INTO asset_application_links SELECT a.id,e.* FROM assets a CROSS JOIN LATERAL public.asset_application_edges(a.source,a.management) e;
CREATE TRIGGER asset_application_links AFTER INSERT OR UPDATE OR DELETE ON assets FOR EACH ROW EXECUTE FUNCTION public.maintain_asset_application_links();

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

DO $migration$ DECLARE t record; ddl text := $schema$CREATE TABLE source_application_fields(
 row_id bigint PRIMARY KEY REFERENCES source_entity_profiles(row_id) ON DELETE CASCADE,
 source_id text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,data jsonb NOT NULL);
CREATE INDEX source_application_identity_idx ON source_application_fields(source_id,tenant_id,object_id);
CREATE INDEX source_application_name_idx ON source_application_fields(source_id,lower(data->>'display_name'),object_id);
CREATE INDEX source_application_key_idx ON source_application_fields(('entra:'||tenant_id||':'||object_id)) WHERE source_id='enterprise';
CREATE INDEX source_entity_entra_key_idx ON source_entity_profiles(('entra:'||tenant_id||':'||object_id)) WHERE retired_at IS NULL AND source_id='enterprise' AND collection='Resources';
INSERT INTO source_application_fields SELECT row_id,source_id,tenant_id,object_id,public.application_fields(source_id,data)
 FROM source_entity_profiles WHERE retired_at IS NULL AND
 ((source_id IN ('enterprise','provisioning') AND collection='Resources') OR (source_id='access' AND collection='Records'));
CREATE TRIGGER application_fields AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_application_fields();
CREATE TABLE asset_application_links(asset_id text NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
 tenant_id text NOT NULL,service_principal_id text NOT NULL,name text NOT NULL,mapping_status text NOT NULL,
 PRIMARY KEY(asset_id,tenant_id,service_principal_id));
CREATE INDEX asset_application_identity_idx ON asset_application_links(tenant_id,service_principal_id,asset_id);
INSERT INTO asset_application_links SELECT a.id,e.* FROM assets a CROSS JOIN LATERAL public.asset_application_edges(a.source,a.management) e;
CREATE TRIGGER asset_application_links AFTER INSERT OR UPDATE OR DELETE ON assets FOR EACH ROW EXECUTE FUNCTION public.maintain_asset_application_links();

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
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\msource_application_fields\M',quote_ident(t.prefix || '_source_application_fields'),'g'),'\msource_application_identity_idx\M',quote_ident(t.prefix || '_source_application_identity_idx'),'g'),'\msource_application_name_idx\M',quote_ident(t.prefix || '_source_application_name_idx'),'g'),'\msource_application_key_idx\M',quote_ident(t.prefix || '_source_application_key_idx'),'g'),'\msource_entity_entra_key_idx\M',quote_ident(t.prefix || '_source_entity_entra_key_idx'),'g'),'\masset_application_links\M',quote_ident(t.prefix || '_asset_application_links'),'g'),'\masset_application_identity_idx\M',quote_ident(t.prefix || '_asset_application_identity_idx'),'g'),'\msource_entity_profiles\M',quote_ident(t.prefix || '_source_entity_profiles'),'g'),'\msource_entity_current\M',quote_ident(t.prefix || '_source_entity_current'),'g'),'\msource_documents\M',quote_ident(t.prefix || '_source_documents'),'g'),'\mit_applications\M',quote_ident(t.prefix || '_it_applications'),'g'),'\mit_snapshots\M',quote_ident(t.prefix || '_it_snapshots'),'g'),'\mplatform_entra_reviews\M',quote_ident(t.prefix || '_platform_entra_reviews'),'g'),'\mplatform_entra_applications\M',quote_ident(t.prefix || '_platform_entra_applications'),'g'),'\massets\M',quote_ident(t.prefix || '_assets'),'g');
  END IF;
 END LOOP;
END $migration$;
