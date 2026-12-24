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
