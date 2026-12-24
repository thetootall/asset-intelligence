CREATE TABLE jamf_configuration (id boolean PRIMARY KEY DEFAULT true CHECK(id), config jsonb NOT NULL, version bigint NOT NULL DEFAULT 1, last_check jsonb, updated_by text NOT NULL);
CREATE TABLE jamf_run_state (run_id uuid PRIMARY KEY REFERENCES collection.runs(id), fingerprint text NOT NULL);
CREATE TABLE jamf_receipts (run_id uuid NOT NULL REFERENCES collection.runs(id), object_id text NOT NULL, digest text NOT NULL, committed_at timestamptz NOT NULL DEFAULT clock_timestamp(), PRIMARY KEY(run_id,object_id));
CREATE INDEX jamf_profile_grid_idx ON source_device_profiles(lower(data->>'DeviceName'),object_id) WHERE source_id='jamf_devices' AND collection='Resources' AND retired_at IS NULL;
DROP TRIGGER source_device_profile ON source_records;
CREATE TRIGGER source_device_profile AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('entra_devices','intune_devices','defender_devices','jamf_devices') AND NEW.collection='Resources') EXECUTE FUNCTION public.maintain_device_profile();

DO $m$ DECLARE t record; p text; BEGIN
 FOR t IN SELECT code FROM platform_tenants WHERE status='Ready' LOOP
 p:=lower(t.code)||'_';
 IF to_regclass(format('collection.%I',p||'runs')) IS NOT NULL THEN
 EXECUTE format('CREATE TABLE %I (id boolean PRIMARY KEY DEFAULT true CHECK(id), config jsonb NOT NULL, version bigint NOT NULL DEFAULT 1, last_check jsonb, updated_by text NOT NULL)',p||'jamf_configuration');
 EXECUTE format('CREATE TABLE %I (run_id uuid PRIMARY KEY REFERENCES collection.%I(id), fingerprint text NOT NULL)',p||'jamf_run_state',p||'runs');
 EXECUTE format('CREATE TABLE %I (run_id uuid NOT NULL REFERENCES collection.%I(id), object_id text NOT NULL, digest text NOT NULL, committed_at timestamptz NOT NULL DEFAULT clock_timestamp(), PRIMARY KEY(run_id,object_id))',p||'jamf_receipts',p||'runs');
 END IF;
 IF to_regclass(format('public.%I',p||'source_device_profiles')) IS NOT NULL THEN
 EXECUTE format('CREATE INDEX %I ON %I(lower(data->>''DeviceName''),object_id) WHERE source_id=''jamf_devices'' AND collection=''Resources'' AND retired_at IS NULL',p||'jamf_profile_grid_idx',p||'source_device_profiles');
 END IF;
 IF to_regclass(format('public.%I',p||'source_records')) IS NOT NULL AND to_regclass(format('public.%I',p||'source_device_profiles')) IS NOT NULL THEN
 EXECUTE format('DROP TRIGGER IF EXISTS source_device_profile ON %I',p||'source_records');
 EXECUTE format('CREATE TRIGGER source_device_profile AFTER INSERT OR UPDATE ON %I FOR EACH ROW
 WHEN (NEW.source_id IN (''entra_devices'',''intune_devices'',''defender_devices'',''jamf_devices'') AND NEW.collection=''Resources'') EXECUTE FUNCTION public.maintain_device_profile()',p||'source_records');
 END IF;
 END LOOP;
END $m$;

CREATE FUNCTION public.endpoint_jamf_data(base jsonb,j jsonb,n bigint) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 WITH conflicts AS (SELECT k FROM (VALUES
 ('manufacturer',base->'manufacturer',j->'Manufacturer'),('model',base->'model',j->'Model'),
 ('serial',base->'serial',j->'SerialNumber'),('ram_bytes',base->'ram_bytes',j->'PhysicalMemoryInBytes'),
 ('storage_total_bytes',base->'storage_total_bytes',j->'TotalStorageSpaceInBytes'),
 ('storage_used_bytes',base->'storage_used_bytes',j->'UsedStorageSpaceInBytes'),('encrypted',base->'encrypted',j->'IsEncrypted')
 ) fields(k,existing,incoming) WHERE n=1 AND existing IS NOT NULL AND existing<>'null'::jsonb AND incoming IS NOT NULL AND incoming<>'null'::jsonb AND existing<>incoming AND lower(existing#>>'{}')<>lower(incoming#>>'{}'))
 SELECT base || jsonb_build_object('jamf_records',n,'jamf_assigned_user',CASE WHEN n=1 THEN j->'AssignedUser' END,
 'last_jamf_inventory',CASE WHEN n=1 THEN j->'InventoryReportDate' END,
 'coverage',CASE WHEN n>0 THEN (base->>'coverage')||' + Jamf' ELSE base->>'coverage' END) ||
 CASE WHEN n=1 AND (base->>'intune_records')::bigint=0 THEN jsonb_build_object(
 'manufacturer',coalesce(nullif(base->'manufacturer','null'),j->'Manufacturer'),'model',coalesce(nullif(base->'model','null'),j->'Model'),
 'serial',j->'SerialNumber','ram_bytes',j->'PhysicalMemoryInBytes','storage_total_bytes',j->'TotalStorageSpaceInBytes','storage_used_bytes',j->'UsedStorageSpaceInBytes','encrypted',j->'IsEncrypted') ELSE '{}'::jsonb END
 || coalesce((SELECT jsonb_object_agg(k,'null'::jsonb) FROM conflicts),'{}')
 || jsonb_build_object('hardware_conflicts',coalesce((SELECT jsonb_agg(k ORDER BY k) FROM conflicts),'[]'))
$fn$;
CREATE OR REPLACE FUNCTION public.endpoint_directory_key(source text,body jsonb,row_id bigint) RETURNS text LANGUAGE sql IMMUTABLE AS $fn$
 SELECT CASE WHEN source='entra_devices' THEN coalesce(nullif(nullif(lower(body->>'DeviceId'),''),'00000000-0000-0000-0000-000000000000'),'unlinked:'||row_id)
 ELSE nullif(nullif(lower(CASE source WHEN 'intune_devices' THEN body->>'AzureADDeviceId' WHEN 'defender_devices' THEN body->>'AadDeviceId' WHEN 'jamf_devices' THEN body->>'VerifiedEntraDeviceId' END),''),'00000000-0000-0000-0000-000000000000') END
$fn$;
CREATE OR REPLACE FUNCTION public.refresh_endpoint_directory_key(sch text,p text,t text,k text) RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE e record; n bigint; endpoint text; ni bigint; nd bigint; i jsonb; d jsonb; names text; j jsonb; nj bigint; BEGIN
 IF k IS NULL THEN RETURN; END IF;
 PERFORM pg_advisory_xact_lock(hashtextextended(sch||p||t||k,960));
 EXECUTE format('SELECT count(*),min(object_id) FROM %I.%I WHERE source_id=''entra_devices'' AND collection=''Resources'' AND retired_at IS NULL AND tenant_id=$1 AND public.endpoint_directory_key(source_id,data,row_id)=$2',sch,p||'source_device_profiles') INTO n,endpoint USING t,k;
 -- Keep unchanged links: deleting/reinserting them fans out across every installed
 -- application and retains an advisory lock per installation until commit.
 EXECUTE format('DELETE FROM %I.%I l WHERE l.tenant_id=$1 AND l.directory_key=$2 AND ($3<>1 OR l.endpoint_id IS DISTINCT FROM $4 OR NOT EXISTS(SELECT 1 FROM %I.%I r WHERE r.row_id=l.row_id AND r.tenant_id=$1 AND r.source_id=l.source_id AND r.object_id=l.inventory_id AND r.collection=''Resources'' AND r.retired_at IS NULL AND public.endpoint_directory_key(r.source_id,r.data,r.row_id)=$2))',sch,p||'endpoint_inventory_links',sch,p||'source_device_profiles') USING t,k,n,endpoint;
 EXECUTE format('DELETE FROM %I.%I e WHERE e.tenant_id=$1 AND e.directory_key=$2 AND NOT EXISTS(SELECT 1 FROM %I.%I r WHERE r.row_id=e.row_id AND r.tenant_id=$1 AND r.source_id=''entra_devices'' AND r.collection=''Resources'' AND r.retired_at IS NULL AND public.endpoint_directory_key(r.source_id,r.data,r.row_id)=$2)',sch,p||'endpoint_device_index',sch,p||'source_device_profiles') USING t,k;
 IF n=1 THEN
  EXECUTE format('INSERT INTO %I.%I AS l(row_id,tenant_id,source_id,inventory_id,endpoint_id,directory_key) SELECT r.row_id,r.tenant_id,r.source_id,r.object_id,$3,$2 FROM %I.%I r WHERE r.tenant_id=$1 AND r.source_id IN (''intune_devices'',''defender_devices'',''jamf_devices'') AND r.collection=''Resources'' AND r.retired_at IS NULL AND public.endpoint_directory_key(r.source_id,r.data,r.row_id)=$2 ON CONFLICT(row_id) DO UPDATE SET tenant_id=EXCLUDED.tenant_id,source_id=EXCLUDED.source_id,inventory_id=EXCLUDED.inventory_id,endpoint_id=EXCLUDED.endpoint_id,directory_key=EXCLUDED.directory_key WHERE (l.tenant_id,l.source_id,l.inventory_id,l.endpoint_id,l.directory_key) IS DISTINCT FROM (EXCLUDED.tenant_id,EXCLUDED.source_id,EXCLUDED.inventory_id,EXCLUDED.endpoint_id,EXCLUDED.directory_key)',sch,p||'endpoint_inventory_links',sch,p||'source_device_profiles') USING t,k,endpoint;
 END IF;
 EXECUTE format('SELECT count(*) FILTER(WHERE r.source_id=''intune_devices''),count(*) FILTER(WHERE r.source_id=''defender_devices''),(jsonb_agg(r.data ORDER BY r.object_id) FILTER(WHERE r.source_id=''intune_devices''))->0,(jsonb_agg(r.data ORDER BY r.object_id) FILTER(WHERE r.source_id=''defender_devices''))->0 FROM %I.%I l JOIN %I.%I r ON r.row_id=l.row_id WHERE l.tenant_id=$1 AND l.directory_key=$2',sch,p||'endpoint_inventory_links',sch,p||'source_device_profiles') INTO ni,nd,i,d USING t,k;
 EXECUTE format('SELECT string_agg(DISTINCT coalesce(u->>''userPrincipalName'',u->>''displayName''),'', '' ORDER BY coalesce(u->>''userPrincipalName'',u->>''displayName'')) FROM %I.%I l JOIN %I.%I r ON r.row_id=l.row_id CROSS JOIN LATERAL jsonb_array_elements(coalesce(r.data->''PrimaryUsers'',''[]'')) u WHERE l.tenant_id=$1 AND l.directory_key=$2 AND l.source_id=''intune_devices''',sch,p||'endpoint_inventory_links',sch,p||'source_device_profiles') INTO names USING t,k;
 EXECUTE format('SELECT count(*),(jsonb_agg(r.data ORDER BY r.object_id))->0 FROM %I.%I l JOIN %I.%I r ON r.row_id=l.row_id WHERE l.tenant_id=$1 AND l.directory_key=$2 AND l.source_id=''jamf_devices''',sch,p||'endpoint_inventory_links',sch,p||'source_device_profiles') INTO nj,j USING t,k;
 FOR e IN EXECUTE format('SELECT row_id,object_id,data FROM %I.%I WHERE source_id=''entra_devices'' AND collection=''Resources'' AND retired_at IS NULL AND tenant_id=$1 AND public.endpoint_directory_key(source_id,data,row_id)=$2',sch,p||'source_device_profiles') USING t,k LOOP
  EXECUTE format('INSERT INTO %I.%I AS x(row_id,tenant_id,endpoint_id,directory_key,data) VALUES($1,$2,$3,$4,public.endpoint_jamf_data(public.endpoint_device_data($3,$5,$6,$7,$8,$9,$10),$11,$12)) ON CONFLICT(row_id) DO UPDATE SET tenant_id=EXCLUDED.tenant_id,endpoint_id=EXCLUDED.endpoint_id,directory_key=EXCLUDED.directory_key,data=EXCLUDED.data WHERE (x.tenant_id,x.endpoint_id,x.directory_key,x.data) IS DISTINCT FROM (EXCLUDED.tenant_id,EXCLUDED.endpoint_id,EXCLUDED.directory_key,EXCLUDED.data)',sch,p||'endpoint_device_index') USING e.row_id,t,e.object_id,k,e.data,i,d,ni,nd,names,j,nj;
 END LOOP;
END $fn$;

CREATE OR REPLACE FUNCTION public.entity_profile(source text,kind text,body jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT CASE
 WHEN source='shadow_ai' AND kind='Resources' THEN body-'Apps'-'Catalog'-'Endpoint'
 WHEN source='defender_cloud_apps' AND kind='Resources' THEN CASE WHEN body->>'Kind'='App' THEN body||jsonb_build_object('App',(body->'App')-'Users') ELSE body END
 WHEN source='defender_endpoint' AND kind='Resources' AND body->>'Kind'='Manifest' THEN body
 WHEN source IN ('entra_soa','exchange_soa') AND kind='Resources' THEN body-'Records'
 WHEN source='onprem_ad' AND kind IN ('Records','CloudEvidence') THEN body-'attributes'-'multi_value_attributes'
 WHEN source='jamf_devices' AND kind='Software' THEN body
 WHEN source IN ('intune_devices','defender_devices','jamf_devices') AND kind IN ('SoftwareReleases','SoftwareInstallations','SoftwareEvidence') THEN body-'raw'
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
CREATE OR REPLACE FUNCTION public.maintain_device_profile() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE prefix text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records'));
BEGIN
 EXECUTE format('INSERT INTO %I.%I(row_id,source_id,collection,tenant_id,object_id,data,retired_at,software_count)
 VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT(row_id) DO UPDATE SET source_id=EXCLUDED.source_id,collection=EXCLUDED.collection,tenant_id=EXCLUDED.tenant_id,object_id=EXCLUDED.object_id,data=EXCLUDED.data,retired_at=EXCLUDED.retired_at,software_count=EXCLUDED.software_count',
 TG_TABLE_SCHEMA,prefix || 'source_device_profiles')
 USING NEW.row_id,NEW.source_id,NEW.collection,NEW.tenant_id,NEW.object_id,NEW.data-'InstalledSoftware'-'SoftwareInventory'-'Storage',NEW.retired_at,jsonb_array_length(NEW.data->'InstalledSoftware');
 RETURN NULL;
END $fn$;
CREATE TRIGGER jamf_entity_profile AFTER INSERT OR UPDATE ON source_records FOR EACH ROW WHEN (NEW.source_id='jamf_devices' AND NEW.collection IN ('Software','SoftwareReleases','SoftwareInstallations','SoftwareEvidence')) EXECUTE FUNCTION public.maintain_entity_profile();
DO $m$ DECLARE t record; BEGIN FOR t IN SELECT code FROM platform_tenants WHERE status='Ready' LOOP IF to_regclass(format('public.%I',lower(t.code)||'_source_records')) IS NOT NULL AND to_regclass(format('public.%I',lower(t.code)||'_source_entity_profiles')) IS NOT NULL THEN EXECUTE format('CREATE TRIGGER jamf_entity_profile AFTER INSERT OR UPDATE ON %I FOR EACH ROW WHEN (NEW.source_id=''jamf_devices'' AND NEW.collection IN (''Software'',''SoftwareReleases'',''SoftwareInstallations'',''SoftwareEvidence'')) EXECUTE FUNCTION public.maintain_entity_profile()',lower(t.code)||'_source_records'); END IF; END LOOP; END $m$;

-- Derived policy only: source evidence and completed collection generations are unchanged.
CREATE FUNCTION public.jamf_version_at_least(actual text, minimum text) RETURNS boolean
LANGUAGE plpgsql IMMUTABLE AS $fn$
DECLARE a numeric[]; b numeric[]; n integer;
BEGIN
 IF actual IS NULL OR minimum IS NULL OR length(actual)>80 OR length(minimum)>80
 OR actual !~ '^[0-9]+(\.[0-9]+)*$' OR minimum !~ '^[0-9]+(\.[0-9]+)*$' THEN RETURN NULL; END IF;
 a:=string_to_array(actual,'.')::numeric[]; b:=string_to_array(minimum,'.')::numeric[];
 IF EXISTS(SELECT 1 FROM unnest(a||b) v WHERE v>18446744073709551615) THEN RETURN NULL; END IF;
 n:=greatest(cardinality(a),cardinality(b));
 WHILE cardinality(a)<n LOOP a:=array_append(a,0); END LOOP;
 WHILE cardinality(b)<n LOOP b:=array_append(b,0); END LOOP;
 RETURN a>=b;
END $fn$;

CREATE FUNCTION public.jamf_readiness(body jsonb,rules jsonb,apps jsonb,at_time timestamptz) RETURNS jsonb
LANGUAGE plpgsql IMMUTABLE AS $fn$
DECLARE checks jsonb:='[]'; requirement record; name text; pass boolean; state text; actual jsonb; expected jsonb; observed timestamptz; overall text;
BEGIN
 FOR name,actual,expected IN SELECT * FROM (VALUES
 ('Operating system',body->'OsVersion',rules->'minimum_os'),
 ('Boot storage',body->'FreeStorageSpaceInBytes',rules->'minimum_free_bytes'),
 ('Inventory freshness',body->'InventoryReportDate',rules->'maximum_inventory_age_hours'),
 ('Jamf management',body->'Managed',CASE WHEN rules->'require_managed'='true'::jsonb THEN 'true'::jsonb END),
 ('FileVault',body->'IsEncrypted',CASE WHEN rules->'require_filevault'='true'::jsonb THEN 'true'::jsonb END),
 ('Battery health',body->'BatteryHealth',CASE WHEN rules->'require_healthy_battery'='true'::jsonb THEN 'true'::jsonb END)
 ) fields(name,actual,expected) WHERE fields.expected IS NOT NULL AND fields.expected<>'null'::jsonb LOOP
   pass:=NULL; state:=NULL;
   IF name='Operating system' THEN pass:=public.jamf_version_at_least(actual#>>'{}',expected#>>'{}');
   ELSIF name='Boot storage' AND jsonb_typeof(actual)='number' THEN pass:=(actual#>>'{}')::numeric >= (expected#>>'{}')::numeric;
   ELSIF name='Inventory freshness' AND jsonb_typeof(actual)='string' THEN
     BEGIN observed:=(actual#>>'{}')::timestamptz; pass:=observed<=at_time AND at_time-observed<=make_interval(hours=>(expected#>>'{}')::integer); EXCEPTION WHEN invalid_datetime_format OR datetime_field_overflow THEN pass:=NULL; END;
   ELSIF name IN ('Jamf management','FileVault') AND jsonb_typeof(actual)='boolean' THEN pass:=(actual#>>'{}')::boolean;
   ELSIF name='Battery health' THEN
     IF body->>'BatteryApplicability'='Not applicable' THEN state:='Not applicable';
     ELSIF actual='"NORMAL"'::jsonb THEN pass:=true;
     ELSIF actual IN ('"SERVICE_RECOMMENDED"'::jsonb,'"NON_GENUINE"'::jsonb) THEN pass:=false; END IF;
   END IF;
   state:=coalesce(state,CASE WHEN pass THEN 'Ready' WHEN NOT pass THEN 'Needs attention' ELSE 'Unknown' END);
   checks:=checks||jsonb_build_array(jsonb_build_object('name',name,'status',state,'observed',actual,'required',expected));
 END LOOP;
 FOR requirement IN SELECT key,value FROM jsonb_each_text(coalesce(rules->'applications','{}')) LOOP
   SELECT CASE WHEN count(*)=0 THEN false WHEN bool_or(public.jamf_version_at_least(a->>'version',requirement.value)) THEN true
    WHEN bool_or(public.jamf_version_at_least(a->>'version',requirement.value) IS NULL) THEN NULL ELSE false END INTO pass
    FROM jsonb_array_elements(coalesce(apps,'[]')) a WHERE a->>'bundleId'=requirement.key;
   checks:=checks||jsonb_build_array(jsonb_build_object('name','Application '||requirement.key,'status',CASE WHEN pass THEN 'Ready' WHEN NOT pass THEN 'Needs attention' ELSE 'Unknown' END,'required',requirement.value));
 END LOOP;
 overall:=CASE WHEN checks='[]'::jsonb THEN 'Unknown'
 WHEN EXISTS(SELECT 1 FROM jsonb_array_elements(checks) c WHERE c->>'status'='Needs attention') THEN 'Needs attention'
 WHEN EXISTS(SELECT 1 FROM jsonb_array_elements(checks) c WHERE c->>'status'='Unknown') THEN 'Unknown'
 ELSE 'Ready' END;
 RETURN jsonb_build_object('status',overall,'rule_version',coalesce(rules->'version','0'::jsonb),'evaluated_at',at_time,'checks',checks);
END $fn$;

CREATE INDEX jamf_required_app_idx ON source_entity_profiles((data->>'inventory_id'),(data->>'bundle_id')) WHERE source_id='jamf_devices' AND collection='SoftwareInstallations' AND retired_at IS NULL;
DO $m$ DECLARE t record; BEGIN FOR t IN SELECT code FROM platform_tenants WHERE status='Ready' LOOP IF to_regclass(format('public.%I',lower(t.code)||'_source_entity_profiles')) IS NOT NULL THEN EXECUTE format('CREATE INDEX %I ON %I((data->>''inventory_id''),(data->>''bundle_id'')) WHERE source_id=''jamf_devices'' AND collection=''SoftwareInstallations'' AND retired_at IS NULL',lower(t.code)||'_jamf_required_app_idx',lower(t.code)||'_source_entity_profiles'); END IF; END LOOP; END $m$;

-- Shared origin budget is control-plane state, not workspace inventory.
CREATE TABLE public.platform_jamf_request_budget(origin text PRIMARY KEY,next_at timestamptz NOT NULL);
