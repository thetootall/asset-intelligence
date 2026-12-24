-- Current catalog profiles exclude transport wrappers and history/member arrays.
-- Detailed source evidence remains available through its exact row identity.
CREATE FUNCTION public.profile_upn_domain(upn text) RETURNS text LANGUAGE sql IMMUTABLE AS $fn$
 SELECT CASE WHEN split_part(upn,'@',1)<>'' AND array_length(string_to_array(upn,'@'),1)=2
 AND length(split_part(upn,'@',2))<=253 AND split_part(upn,'@',2) LIKE '%.%'
 AND NOT EXISTS(SELECT 1 FROM unnest(string_to_array(split_part(upn,'@',2),'.')) label
   WHERE label !~ '^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$')
 THEN split_part(upn,'@',2) ELSE 'Unknown' END
$fn$;
CREATE FUNCTION public.provisioning_upn_mappings(body jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT coalesce(jsonb_agg(mapping ORDER BY mapping::text),'[]'::jsonb) FROM (
 SELECT DISTINCT jsonb_build_object('job',j->>'JobId','target_attribute',a->>'targetAttributeName','source',a->'source','matching_priority',a->'matchingPriority') AS mapping
 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(body#>'{Provisioning,Jobs}')='array' THEN body#>'{Provisioning,Jobs}' ELSE '[]'::jsonb END) j
 CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(j#>'{Schema,synchronizationRules}')='array' THEN j#>'{Schema,synchronizationRules}' ELSE '[]'::jsonb END) r
 CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(r->'objectMappings')='array' THEN r->'objectMappings' ELSE '[]'::jsonb END) o
 CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(o->'attributeMappings')='array' THEN o->'attributeMappings' ELSE '[]'::jsonb END) a
 WHERE (a->'source')::text ~* '(^|[^a-z0-9_])userPrincipalName([^a-z0-9_]|$)'
 ) mappings
$fn$;
CREATE FUNCTION public.package_resource_ids(body jsonb) RETURNS text[] LANGUAGE sql IMMUTABLE AS $fn$
 SELECT coalesce(array_agg(DISTINCT lower(r->>'ResourceOriginId')) FILTER(WHERE nullif(r->>'ResourceOriginId','') IS NOT NULL),ARRAY[]::text[])
 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(body->'ResourceRoles')='array' THEN body->'ResourceRoles' ELSE '[]'::jsonb END) r
$fn$;
CREATE FUNCTION public.entity_profile(source text,kind text,body jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT CASE
 WHEN source='shadow_ai' AND kind='Resources' THEN body-'Apps'-'Catalog'-'Endpoint'
 WHEN source='defender_cloud_apps' AND kind='Resources' THEN CASE WHEN body->>'Kind'='App' THEN body||jsonb_build_object('App',(body->'App')-'Users') ELSE body END
 WHEN source='defender_endpoint' AND kind='Resources' AND body->>'Kind'='Manifest' THEN body
 WHEN source IN ('entra_soa','exchange_soa') AND kind='Resources' THEN body-'Records'
 WHEN source='onprem_ad' AND kind IN ('Records','CloudEvidence') THEN body-'attributes'-'multi_value_attributes'
 WHEN source IN ('intune_devices','defender_devices') AND kind IN ('SoftwareReleases','SoftwareInstallations','SoftwareEvidence') THEN body-'raw'
 WHEN source='m365' AND kind='Resources' THEN jsonb_build_object('Id',body->'Id','ReportPeriod',body->'ReportPeriod','Capabilities',body->'Capabilities')
 WHEN (source='users' AND kind='Users') OR (source='enterprise' AND kind='Resources')
 OR (source IN ('groups','governance') AND kind IN ('Resources','Members'))
 OR (source='provisioning' AND kind='Resources') OR (source='packages' AND kind='Packages')
 OR (source='assignments' AND kind IN ('Records','FailedApplicationQuerySamples'))
 OR (source='access' AND kind IN ('Records','DailyActivity'))
 OR (source='m365' AND kind IN ('UserMetrics','Subscriptions'))
 OR (source IN ('svr','sdhc_guests') AND kind='Records')
 THEN (body - ARRAY['Members','DailyActivity','UserActivity','InstalledSoftware','SoftwareInventory','Endpoint','raw','Raw','native','Native'])
  || CASE WHEN body ? 'SourceFields' THEN jsonb_build_object('SourceFields',jsonb_build_object(
    'reporter',body#>'{SourceFields,reporter}','creator',body#>'{SourceFields,creator}','assignee',body#>'{SourceFields,assignee}')) ELSE '{}'::jsonb END
  || CASE WHEN source='provisioning' AND jsonb_typeof(body#>'{Provisioning,Jobs}')='array' THEN
   jsonb_build_object('UpnMappings',public.provisioning_upn_mappings(body),'Provisioning',(body->'Provisioning') || jsonb_build_object('Jobs',
    coalesce((SELECT jsonb_agg(j-'Schema') FROM jsonb_array_elements(body#>'{Provisioning,Jobs}') j),'[]'::jsonb)))
   ELSE '{}'::jsonb END
 END
$fn$;
CREATE FUNCTION public.maintain_entity_profile() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records')); body jsonb; BEGIN
 body := public.entity_profile(NEW.source_id,NEW.collection,NEW.data);
 IF body IS NULL THEN
  IF TG_OP='UPDATE' THEN EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_entity_profiles') USING NEW.row_id; END IF;
 ELSE
  EXECUTE format('INSERT INTO %I.%I AS target(row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,data,retired_at)
   VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT(row_id) DO UPDATE SET source_id=EXCLUDED.source_id,collection=EXCLUDED.collection,
   tenant_id=EXCLUDED.tenant_id,object_id=EXCLUDED.object_id,parent_id=EXCLUDED.parent_id,ordinal=EXCLUDED.ordinal,data=EXCLUDED.data,retired_at=EXCLUDED.retired_at
   WHERE (target.source_id,target.collection,target.tenant_id,target.object_id,target.parent_id,target.ordinal,target.data,target.retired_at)
   IS DISTINCT FROM (EXCLUDED.source_id,EXCLUDED.collection,EXCLUDED.tenant_id,EXCLUDED.object_id,EXCLUDED.parent_id,EXCLUDED.ordinal,EXCLUDED.data,EXCLUDED.retired_at)',TG_TABLE_SCHEMA,p||'source_entity_profiles')
   USING NEW.row_id,NEW.source_id,NEW.collection,NEW.tenant_id,NEW.object_id,NEW.parent_id,NEW.ordinal,body,NEW.retired_at;
 END IF;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.maintain_authority_profile() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records')); BEGIN
 -- Normalize only at ingestion. Page reads never expand the retained bundle.
 EXECUTE format('INSERT INTO %I.%I AS target(row_id,source_id,tenant_id,object_id,kind,data)
 SELECT $1,$2,$3,r->>''Id'',r->>''Kind'',r FROM jsonb_array_elements(coalesce($4->''Records'',''[]'')) r
 ON CONFLICT(row_id,object_id) DO UPDATE SET source_id=EXCLUDED.source_id,tenant_id=EXCLUDED.tenant_id,kind=EXCLUDED.kind,data=EXCLUDED.data
 WHERE (target.source_id,target.tenant_id,target.kind,target.data) IS DISTINCT FROM (EXCLUDED.source_id,EXCLUDED.tenant_id,EXCLUDED.kind,EXCLUDED.data)',TG_TABLE_SCHEMA,p||'source_authority_records') USING NEW.row_id,NEW.source_id,NEW.tenant_id,NEW.data;
 EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1 AND NOT EXISTS(SELECT 1 FROM jsonb_array_elements(coalesce($2->''Records'',''[]'')) r WHERE r->>''Id''=object_id)',TG_TABLE_SCHEMA,p||'source_authority_records') USING NEW.row_id,NEW.data;
 RETURN NULL;
END $fn$;

LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_entity_profiles (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL, collection text NOT NULL, tenant_id text NOT NULL,
 object_id text NOT NULL, parent_id text NOT NULL, ordinal bigint NOT NULL,
 data jsonb NOT NULL, retired_at timestamptz,
 name_key text GENERATED ALWAYS AS (lower(regexp_replace(btrim(coalesce(data->>'DisplayName',data->>'OfficialApplicationName','')),'[[:space:]]+',' ','g'))) STORED,
 upn_key text GENERATED ALWAYS AS (lower(btrim(coalesce(data->>'UserPrincipalName','')))) STORED,
 mail_key text GENERATED ALWAYS AS (lower(btrim(coalesce(data->>'Mail','')))) STORED
);
CREATE INDEX source_entity_object_idx ON source_entity_profiles(source_id,collection,tenant_id,object_id) WHERE retired_at IS NULL;
CREATE INDEX source_entity_parent_idx ON source_entity_profiles(source_id,collection,tenant_id,parent_id,ordinal) WHERE retired_at IS NULL;
CREATE INDEX source_entity_page_idx ON source_entity_profiles(source_id,collection,tenant_id,name_key,object_id) WHERE retired_at IS NULL;
CREATE INDEX source_entity_upn_idx ON source_entity_profiles(source_id,collection,tenant_id,upn_key) WHERE retired_at IS NULL;
CREATE INDEX source_entity_mail_idx ON source_entity_profiles(source_id,collection,tenant_id,mail_key) WHERE retired_at IS NULL;
CREATE INDEX source_entity_app_idx ON source_entity_profiles(source_id,collection,tenant_id,lower(data->>'AppId')) WHERE retired_at IS NULL;
CREATE INDEX source_entity_svr_idx ON source_entity_profiles(source_id,collection,tenant_id,(data->>'SvrRequestKey')) WHERE retired_at IS NULL;
CREATE INDEX source_entity_unit_idx ON source_entity_profiles(source_id,collection,tenant_id,lower(data->>'WorkdayBusinessLineCode')) WHERE retired_at IS NULL;
CREATE INDEX source_entity_unit_name_idx ON source_entity_profiles(source_id,collection,tenant_id,lower(data->>'WorkdayBusinessLineCodeName')) WHERE retired_at IS NULL;
CREATE INDEX source_entity_package_resources_idx ON source_entity_profiles USING gin(public.package_resource_ids(data)) WHERE retired_at IS NULL AND source_id='packages' AND collection='Packages';
CREATE INDEX source_entity_assignment_group_idx ON source_entity_profiles(tenant_id,lower(data->>'GroupObjectId')) WHERE retired_at IS NULL AND source_id='assignments' AND collection='Records';
CREATE INDEX source_entity_assignment_person_idx ON source_entity_profiles(tenant_id,lower(data->>'PrincipalId')) WHERE retired_at IS NULL AND source_id='assignments' AND collection='Records';
CREATE INDEX source_entity_m365_person_idx ON source_entity_profiles(tenant_id,lower(data->>'DirectoryUserId')) WHERE retired_at IS NULL AND source_id='m365' AND collection='UserMetrics';
CREATE INDEX source_entity_m365_upn_idx ON source_entity_profiles(tenant_id,lower(data->>'UserPrincipalName')) WHERE retired_at IS NULL AND source_id='m365' AND collection='UserMetrics';
CREATE VIEW source_entity_current AS SELECT row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,data,name_key,upn_key,mail_key
 FROM source_entity_profiles WHERE retired_at IS NULL;
INSERT INTO source_entity_profiles(row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,data,retired_at)
 SELECT row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,public.entity_profile(source_id,collection,data),retired_at
 FROM source_records WHERE source_id IN ('users','enterprise','groups','governance','provisioning','packages','assignments','access','m365','svr','sdhc_guests','entra_soa','exchange_soa','onprem_ad','intune_devices','defender_devices','shadow_ai','defender_cloud_apps','defender_endpoint')
 AND collection IN ('Users','Resources','Members','Packages','Records','DailyActivity','UserMetrics','Subscriptions','FailedApplicationQuerySamples','CloudEvidence','SoftwareReleases','SoftwareInstallations','SoftwareEvidence')
 AND public.entity_profile(source_id,collection,data) IS NOT NULL;
CREATE TRIGGER source_entity_insert AFTER INSERT ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('users','enterprise','groups','governance','provisioning','packages','assignments','access','m365','svr','sdhc_guests','entra_soa','exchange_soa','onprem_ad','intune_devices','defender_devices','shadow_ai','defender_cloud_apps','defender_endpoint') AND NEW.collection IN ('Users','Resources','Members','Packages','Records','DailyActivity','UserMetrics','Subscriptions','FailedApplicationQuerySamples','CloudEvidence','SoftwareReleases','SoftwareInstallations','SoftwareEvidence'))
 EXECUTE FUNCTION public.maintain_entity_profile();
CREATE TRIGGER source_entity_update AFTER UPDATE ON source_records FOR EACH ROW
 WHEN ((NEW.source_id IN ('users','enterprise','groups','governance','provisioning','packages','assignments','access','m365','svr','sdhc_guests','entra_soa','exchange_soa','onprem_ad','intune_devices','defender_devices','shadow_ai','defender_cloud_apps','defender_endpoint') AND NEW.collection IN ('Users','Resources','Members','Packages','Records','DailyActivity','UserMetrics','Subscriptions','FailedApplicationQuerySamples','CloudEvidence','SoftwareReleases','SoftwareInstallations','SoftwareEvidence'))
 OR (OLD.source_id IN ('users','enterprise','groups','governance','provisioning','packages','assignments','access','m365','svr','sdhc_guests','entra_soa','exchange_soa','onprem_ad','intune_devices','defender_devices','shadow_ai','defender_cloud_apps','defender_endpoint') AND OLD.collection IN ('Users','Resources','Members','Packages','Records','DailyActivity','UserMetrics','Subscriptions','FailedApplicationQuerySamples','CloudEvidence','SoftwareReleases','SoftwareInstallations','SoftwareEvidence')))
 EXECUTE FUNCTION public.maintain_entity_profile();
ANALYZE source_entity_profiles;
CREATE TABLE source_authority_records (
 row_id bigint NOT NULL REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,kind text NOT NULL,data jsonb NOT NULL,
 PRIMARY KEY(row_id,object_id)
);
CREATE INDEX source_authority_identity_idx ON source_authority_records(tenant_id,object_id,source_id);
INSERT INTO source_authority_records
 SELECT r.row_id,r.source_id,r.tenant_id,a->>'Id',a->>'Kind',a FROM source_records r CROSS JOIN LATERAL jsonb_array_elements(coalesce(r.data->'Records','[]')) a
 WHERE r.source_id IN ('entra_soa','exchange_soa') AND r.collection='Resources';
CREATE TRIGGER source_authority_profile AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('entra_soa','exchange_soa') AND NEW.collection='Resources')
 EXECUTE FUNCTION public.maintain_authority_profile();
ANALYZE source_authority_records;

DO $migration$ DECLARE t record; ddl text := $schema$LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_entity_profiles (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL, collection text NOT NULL, tenant_id text NOT NULL,
 object_id text NOT NULL, parent_id text NOT NULL, ordinal bigint NOT NULL,
 data jsonb NOT NULL, retired_at timestamptz,
 name_key text GENERATED ALWAYS AS (lower(regexp_replace(btrim(coalesce(data->>'DisplayName',data->>'OfficialApplicationName','')),'[[:space:]]+',' ','g'))) STORED,
 upn_key text GENERATED ALWAYS AS (lower(btrim(coalesce(data->>'UserPrincipalName','')))) STORED,
 mail_key text GENERATED ALWAYS AS (lower(btrim(coalesce(data->>'Mail','')))) STORED
);
CREATE INDEX source_entity_object_idx ON source_entity_profiles(source_id,collection,tenant_id,object_id) WHERE retired_at IS NULL;
CREATE INDEX source_entity_parent_idx ON source_entity_profiles(source_id,collection,tenant_id,parent_id,ordinal) WHERE retired_at IS NULL;
CREATE INDEX source_entity_page_idx ON source_entity_profiles(source_id,collection,tenant_id,name_key,object_id) WHERE retired_at IS NULL;
CREATE INDEX source_entity_upn_idx ON source_entity_profiles(source_id,collection,tenant_id,upn_key) WHERE retired_at IS NULL;
CREATE INDEX source_entity_mail_idx ON source_entity_profiles(source_id,collection,tenant_id,mail_key) WHERE retired_at IS NULL;
CREATE INDEX source_entity_app_idx ON source_entity_profiles(source_id,collection,tenant_id,lower(data->>'AppId')) WHERE retired_at IS NULL;
CREATE INDEX source_entity_svr_idx ON source_entity_profiles(source_id,collection,tenant_id,(data->>'SvrRequestKey')) WHERE retired_at IS NULL;
CREATE INDEX source_entity_unit_idx ON source_entity_profiles(source_id,collection,tenant_id,lower(data->>'WorkdayBusinessLineCode')) WHERE retired_at IS NULL;
CREATE INDEX source_entity_unit_name_idx ON source_entity_profiles(source_id,collection,tenant_id,lower(data->>'WorkdayBusinessLineCodeName')) WHERE retired_at IS NULL;
CREATE INDEX source_entity_package_resources_idx ON source_entity_profiles USING gin(public.package_resource_ids(data)) WHERE retired_at IS NULL AND source_id='packages' AND collection='Packages';
CREATE INDEX source_entity_assignment_group_idx ON source_entity_profiles(tenant_id,lower(data->>'GroupObjectId')) WHERE retired_at IS NULL AND source_id='assignments' AND collection='Records';
CREATE INDEX source_entity_assignment_person_idx ON source_entity_profiles(tenant_id,lower(data->>'PrincipalId')) WHERE retired_at IS NULL AND source_id='assignments' AND collection='Records';
CREATE INDEX source_entity_m365_person_idx ON source_entity_profiles(tenant_id,lower(data->>'DirectoryUserId')) WHERE retired_at IS NULL AND source_id='m365' AND collection='UserMetrics';
CREATE INDEX source_entity_m365_upn_idx ON source_entity_profiles(tenant_id,lower(data->>'UserPrincipalName')) WHERE retired_at IS NULL AND source_id='m365' AND collection='UserMetrics';
CREATE VIEW source_entity_current AS SELECT row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,data,name_key,upn_key,mail_key
 FROM source_entity_profiles WHERE retired_at IS NULL;
INSERT INTO source_entity_profiles(row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,data,retired_at)
 SELECT row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,public.entity_profile(source_id,collection,data),retired_at
 FROM source_records WHERE source_id IN ('users','enterprise','groups','governance','provisioning','packages','assignments','access','m365','svr','sdhc_guests','entra_soa','exchange_soa','onprem_ad','intune_devices','defender_devices','shadow_ai','defender_cloud_apps','defender_endpoint')
 AND collection IN ('Users','Resources','Members','Packages','Records','DailyActivity','UserMetrics','Subscriptions','FailedApplicationQuerySamples','CloudEvidence','SoftwareReleases','SoftwareInstallations','SoftwareEvidence')
 AND public.entity_profile(source_id,collection,data) IS NOT NULL;
CREATE TRIGGER source_entity_insert AFTER INSERT ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('users','enterprise','groups','governance','provisioning','packages','assignments','access','m365','svr','sdhc_guests','entra_soa','exchange_soa','onprem_ad','intune_devices','defender_devices','shadow_ai','defender_cloud_apps','defender_endpoint') AND NEW.collection IN ('Users','Resources','Members','Packages','Records','DailyActivity','UserMetrics','Subscriptions','FailedApplicationQuerySamples','CloudEvidence','SoftwareReleases','SoftwareInstallations','SoftwareEvidence'))
 EXECUTE FUNCTION public.maintain_entity_profile();
CREATE TRIGGER source_entity_update AFTER UPDATE ON source_records FOR EACH ROW
 WHEN ((NEW.source_id IN ('users','enterprise','groups','governance','provisioning','packages','assignments','access','m365','svr','sdhc_guests','entra_soa','exchange_soa','onprem_ad','intune_devices','defender_devices','shadow_ai','defender_cloud_apps','defender_endpoint') AND NEW.collection IN ('Users','Resources','Members','Packages','Records','DailyActivity','UserMetrics','Subscriptions','FailedApplicationQuerySamples','CloudEvidence','SoftwareReleases','SoftwareInstallations','SoftwareEvidence'))
 OR (OLD.source_id IN ('users','enterprise','groups','governance','provisioning','packages','assignments','access','m365','svr','sdhc_guests','entra_soa','exchange_soa','onprem_ad','intune_devices','defender_devices','shadow_ai','defender_cloud_apps','defender_endpoint') AND OLD.collection IN ('Users','Resources','Members','Packages','Records','DailyActivity','UserMetrics','Subscriptions','FailedApplicationQuerySamples','CloudEvidence','SoftwareReleases','SoftwareInstallations','SoftwareEvidence')))
 EXECUTE FUNCTION public.maintain_entity_profile();
ANALYZE source_entity_profiles;
CREATE TABLE source_authority_records (
 row_id bigint NOT NULL REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,kind text NOT NULL,data jsonb NOT NULL,
 PRIMARY KEY(row_id,object_id)
);
CREATE INDEX source_authority_identity_idx ON source_authority_records(tenant_id,object_id,source_id);
INSERT INTO source_authority_records
 SELECT r.row_id,r.source_id,r.tenant_id,a->>'Id',a->>'Kind',a FROM source_records r CROSS JOIN LATERAL jsonb_array_elements(coalesce(r.data->'Records','[]')) a
 WHERE r.source_id IN ('entra_soa','exchange_soa') AND r.collection='Resources';
CREATE TRIGGER source_authority_profile AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('entra_soa','exchange_soa') AND NEW.collection='Resources')
 EXECUTE FUNCTION public.maintain_authority_profile();
ANALYZE source_authority_records;
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\msource_entity_package_resources_idx\M',quote_ident(t.prefix || '_source_entity_package_resources_idx'),'g'),'\msource_entity_assignment_group_idx\M',quote_ident(t.prefix || '_source_entity_assignment_group_idx'),'g'),'\msource_entity_assignment_person_idx\M',quote_ident(t.prefix || '_source_entity_assignment_person_idx'),'g'),'\msource_entity_m365_person_idx\M',quote_ident(t.prefix || '_source_entity_m365_person_idx'),'g'),'\msource_entity_m365_upn_idx\M',quote_ident(t.prefix || '_source_entity_m365_upn_idx'),'g'),'\msource_entity_profiles\M',quote_ident(t.prefix || '_source_entity_profiles'),'g'),'\msource_entity_current\M',quote_ident(t.prefix || '_source_entity_current'),'g'),'\msource_entity_object_idx\M',quote_ident(t.prefix || '_source_entity_object_idx'),'g'),'\msource_entity_parent_idx\M',quote_ident(t.prefix || '_source_entity_parent_idx'),'g'),'\msource_entity_page_idx\M',quote_ident(t.prefix || '_source_entity_page_idx'),'g'),'\msource_entity_upn_idx\M',quote_ident(t.prefix || '_source_entity_upn_idx'),'g'),'\msource_entity_mail_idx\M',quote_ident(t.prefix || '_source_entity_mail_idx'),'g'),'\msource_entity_app_idx\M',quote_ident(t.prefix || '_source_entity_app_idx'),'g'),'\msource_entity_svr_idx\M',quote_ident(t.prefix || '_source_entity_svr_idx'),'g'),'\msource_entity_unit_idx\M',quote_ident(t.prefix || '_source_entity_unit_idx'),'g'),'\msource_entity_unit_name_idx\M',quote_ident(t.prefix || '_source_entity_unit_name_idx'),'g'),'\msource_records\M',quote_ident(t.prefix || '_source_records'),'g'),'\msource_authority_records\M',quote_ident(t.prefix || '_source_authority_records'),'g'),'\msource_authority_identity_idx\M',quote_ident(t.prefix || '_source_authority_identity_idx'),'g'),'\mplatform_entra_applications\M',quote_ident(t.prefix || '_platform_entra_applications'),'g'),'\msource_documents\M',quote_ident(t.prefix || '_source_documents'),'g'),'\mit_applications\M',quote_ident(t.prefix || '_it_applications'),'g'),'\mit_snapshots\M',quote_ident(t.prefix || '_it_snapshots'),'g'),'\mplatform_entra_reviews\M',quote_ident(t.prefix || '_platform_entra_reviews'),'g');
  END IF;
 END LOOP;
END $migration$;
