-- Device list payloads and exact inventory links are maintained on metadata changes.
CREATE FUNCTION public.endpoint_device_data(endpoint_id text,body jsonb,i jsonb,d jsonb,ni bigint,nd bigint,primary_names text) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT jsonb_build_object('id',endpoint_id,'name',body->>'DisplayName','device_id',body->>'DeviceId',
 'manufacturer',coalesce(CASE WHEN ni=1 THEN nullif(i->>'Manufacturer','') END,nullif(body->>'Manufacturer','')),
 'model',coalesce(CASE WHEN ni=1 THEN nullif(i->>'Model','') END,nullif(body->>'Model','')),
 'serial',CASE WHEN ni=1 THEN nullif(i->>'SerialNumber','') END,
 'storage_total_bytes',CASE WHEN ni=1 AND (i->>'TotalStorageSpaceInBytes')::numeric>0 THEN (i->>'TotalStorageSpaceInBytes')::numeric END,
 'storage_used_bytes',CASE WHEN ni=1 AND (i->>'TotalStorageSpaceInBytes')::numeric>0 AND (i->>'FreeStorageSpaceInBytes')::numeric BETWEEN 0 AND (i->>'TotalStorageSpaceInBytes')::numeric THEN (i->>'TotalStorageSpaceInBytes')::numeric-(i->>'FreeStorageSpaceInBytes')::numeric END,
 'ram_bytes',CASE WHEN ni=1 AND (i->>'PhysicalMemoryInBytes')::numeric>0 THEN (i->>'PhysicalMemoryInBytes')::numeric END,
 'os',coalesce(nullif(body->>'OperatingSystem',''),CASE WHEN ni=1 THEN nullif(i->>'OperatingSystem','') END),
 'os_version',coalesce(nullif(body->>'OperatingSystemVersion',''),CASE WHEN ni=1 THEN nullif(i->>'OsVersion','') END),
 'ownership',CASE WHEN ni=1 THEN i->>'ManagedDeviceOwnerType' END,
 'category',CASE WHEN ni=1 THEN nullif(i->>'DeviceCategoryDisplayName','') END,
 'primary_users',primary_names,
 'registered_owners',(SELECT string_agg(coalesce(u->>'userPrincipalName',u->>'displayName'),', ') FROM jsonb_array_elements(coalesce(body->'RegisteredOwners','[]')) u),
 'compliance',CASE WHEN ni=1 THEN i->>'ComplianceState' END,'encrypted',CASE WHEN ni=1 THEN i->'IsEncrypted' END,
 'intune_records',coalesce(ni,0),'defender_records',coalesce(nd,0),
 'health',CASE WHEN nd=1 THEN d->>'HealthStatus' END,'risk',CASE WHEN nd=1 THEN d->>'RiskScore' END,
 'exposure',CASE WHEN nd=1 THEN d->>'ExposureLevel' END,'onboarding',CASE WHEN nd=1 THEN d->>'OnboardingStatus' END,
 'last_sync',CASE WHEN ni=1 THEN i->>'LastSyncDateTime' END,'last_seen',CASE WHEN nd=1 THEN d->>'LastSeen' END,
 'registration_date',body->>'RegistrationDateTime','enabled',body->'AccountEnabled',
 'coverage',CASE WHEN ni>0 AND nd>0 THEN 'Intune and Defender' WHEN ni>0 THEN 'Intune only' WHEN nd>0 THEN 'Defender only' ELSE 'Entra only' END)
$fn$;
CREATE FUNCTION public.endpoint_directory_key(source text,body jsonb,row_id bigint) RETURNS text LANGUAGE sql IMMUTABLE AS $fn$
 SELECT CASE WHEN source='entra_devices' THEN coalesce(nullif(nullif(lower(body->>'DeviceId'),''),'00000000-0000-0000-0000-000000000000'),'unlinked:'||row_id)
 ELSE nullif(nullif(lower(CASE source WHEN 'intune_devices' THEN body->>'AzureADDeviceId' WHEN 'defender_devices' THEN body->>'AadDeviceId' END),''),'00000000-0000-0000-0000-000000000000') END
$fn$;
CREATE FUNCTION public.refresh_endpoint_directory_key(sch text,p text,t text,k text) RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE e record; n bigint; ni bigint; nd bigint; i jsonb; d jsonb; names text; BEGIN
 IF k IS NULL THEN RETURN; END IF;
 PERFORM pg_advisory_xact_lock(hashtextextended(sch||p||t||k,960));
 EXECUTE format('DELETE FROM %I.%I WHERE tenant_id=$1 AND directory_key=$2',sch,p||'endpoint_inventory_links') USING t,k;
 EXECUTE format('DELETE FROM %I.%I WHERE tenant_id=$1 AND directory_key=$2',sch,p||'endpoint_device_index') USING t,k;
 EXECUTE format('SELECT count(*) FROM %I.%I WHERE source_id=''entra_devices'' AND collection=''Resources'' AND retired_at IS NULL AND tenant_id=$1 AND public.endpoint_directory_key(source_id,data,row_id)=$2',sch,p||'source_device_profiles') INTO n USING t,k;
 IF n=1 THEN
  EXECUTE format('INSERT INTO %I.%I(row_id,tenant_id,source_id,inventory_id,endpoint_id,directory_key) SELECT r.row_id,r.tenant_id,r.source_id,r.object_id,e.object_id,$2 FROM %I.%I r CROSS JOIN %I.%I e WHERE e.tenant_id=$1 AND e.source_id=''entra_devices'' AND e.collection=''Resources'' AND e.retired_at IS NULL AND public.endpoint_directory_key(e.source_id,e.data,e.row_id)=$2 AND r.tenant_id=$1 AND r.source_id IN (''intune_devices'',''defender_devices'') AND r.collection=''Resources'' AND r.retired_at IS NULL AND public.endpoint_directory_key(r.source_id,r.data,r.row_id)=$2',sch,p||'endpoint_inventory_links',sch,p||'source_device_profiles',sch,p||'source_device_profiles') USING t,k;
 END IF;
 EXECUTE format('SELECT count(*) FILTER(WHERE r.source_id=''intune_devices''),count(*) FILTER(WHERE r.source_id=''defender_devices''),(jsonb_agg(r.data ORDER BY r.object_id) FILTER(WHERE r.source_id=''intune_devices''))->0,(jsonb_agg(r.data ORDER BY r.object_id) FILTER(WHERE r.source_id=''defender_devices''))->0 FROM %I.%I l JOIN %I.%I r ON r.row_id=l.row_id WHERE l.tenant_id=$1 AND l.directory_key=$2',sch,p||'endpoint_inventory_links',sch,p||'source_device_profiles') INTO ni,nd,i,d USING t,k;
 EXECUTE format('SELECT string_agg(DISTINCT coalesce(u->>''userPrincipalName'',u->>''displayName''),'', '' ORDER BY coalesce(u->>''userPrincipalName'',u->>''displayName'')) FROM %I.%I l JOIN %I.%I r ON r.row_id=l.row_id CROSS JOIN LATERAL jsonb_array_elements(coalesce(r.data->''PrimaryUsers'',''[]'')) u WHERE l.tenant_id=$1 AND l.directory_key=$2 AND l.source_id=''intune_devices''',sch,p||'endpoint_inventory_links',sch,p||'source_device_profiles') INTO names USING t,k;
 FOR e IN EXECUTE format('SELECT row_id,object_id,data FROM %I.%I WHERE source_id=''entra_devices'' AND collection=''Resources'' AND retired_at IS NULL AND tenant_id=$1 AND public.endpoint_directory_key(source_id,data,row_id)=$2',sch,p||'source_device_profiles') USING t,k LOOP
  EXECUTE format('INSERT INTO %I.%I(row_id,tenant_id,endpoint_id,directory_key,data) VALUES($1,$2,$3,$4,public.endpoint_device_data($3,$5,$6,$7,$8,$9,$10))',sch,p||'endpoint_device_index') USING e.row_id,t,e.object_id,k,e.data,i,d,ni,nd,names;
 END LOOP;
END $fn$;
CREATE FUNCTION public.maintain_endpoint_directory_key() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_device_profiles')); old_t text;old_k text;new_t text;new_k text;r record; BEGIN
 IF TG_OP<>'INSERT' THEN old_t:=OLD.tenant_id;old_k:=public.endpoint_directory_key(OLD.source_id,OLD.data,OLD.row_id); END IF;
 IF TG_OP<>'DELETE' THEN new_t:=NEW.tenant_id;new_k:=public.endpoint_directory_key(NEW.source_id,NEW.data,NEW.row_id); END IF;
 FOR r IN SELECT DISTINCT t,k FROM (VALUES(old_t,old_k),(new_t,new_k)) v(t,k) WHERE k IS NOT NULL ORDER BY t,k LOOP
  PERFORM pg_advisory_xact_lock(hashtextextended(TG_TABLE_SCHEMA||p||r.t||r.k,960));
 END LOOP;
 FOR r IN SELECT DISTINCT t,k FROM (VALUES(old_t,old_k),(new_t,new_k)) v(t,k) WHERE k IS NOT NULL ORDER BY t,k LOOP
  PERFORM public.refresh_endpoint_directory_key(TG_TABLE_SCHEMA,p,r.t,r.k);
 END LOOP;
 RETURN NULL;
END $fn$;

CREATE TABLE endpoint_device_index(row_id bigint PRIMARY KEY REFERENCES source_device_profiles(row_id) ON DELETE CASCADE,tenant_id text NOT NULL,endpoint_id text NOT NULL,directory_key text NOT NULL,data jsonb NOT NULL);
CREATE INDEX endpoint_device_identity_idx ON endpoint_device_index(tenant_id,endpoint_id);
CREATE INDEX endpoint_device_key_idx ON endpoint_device_index(tenant_id,directory_key);
CREATE INDEX endpoint_device_name_idx ON endpoint_device_index(lower(data->>'name'),endpoint_id);
CREATE TABLE endpoint_inventory_links(row_id bigint PRIMARY KEY REFERENCES source_device_profiles(row_id) ON DELETE CASCADE,tenant_id text NOT NULL,source_id text NOT NULL,inventory_id text NOT NULL,endpoint_id text NOT NULL,directory_key text NOT NULL);
CREATE INDEX endpoint_inventory_key_idx ON endpoint_inventory_links(tenant_id,directory_key);
CREATE INDEX endpoint_inventory_device_idx ON endpoint_inventory_links(tenant_id,endpoint_id);
CREATE INDEX endpoint_inventory_source_idx ON endpoint_inventory_links(source_id,tenant_id,inventory_id);
CREATE INDEX source_device_directory_key_idx ON source_device_profiles(tenant_id,public.endpoint_directory_key(source_id,data,row_id)) WHERE collection='Resources' AND retired_at IS NULL;
CREATE TRIGGER endpoint_directory_key AFTER INSERT OR UPDATE OR DELETE ON source_device_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_directory_key();
DO $backfill$ DECLARE r record; BEGIN
 FOR r IN SELECT DISTINCT tenant_id,public.endpoint_directory_key(source_id,data,row_id) k FROM source_device_profiles WHERE collection='Resources' AND source_id='entra_devices' AND retired_at IS NULL LOOP
  PERFORM public.refresh_endpoint_directory_key(current_schema(),left('source_device_profiles',length('source_device_profiles')-length('source_'||'device_profiles')),r.tenant_id,r.k);
 END LOOP;
END $backfill$;
ANALYZE endpoint_device_index; ANALYZE endpoint_inventory_links;

DO $migration$ DECLARE t record; ddl text := $schema$CREATE TABLE endpoint_device_index(row_id bigint PRIMARY KEY REFERENCES source_device_profiles(row_id) ON DELETE CASCADE,tenant_id text NOT NULL,endpoint_id text NOT NULL,directory_key text NOT NULL,data jsonb NOT NULL);
CREATE INDEX endpoint_device_identity_idx ON endpoint_device_index(tenant_id,endpoint_id);
CREATE INDEX endpoint_device_key_idx ON endpoint_device_index(tenant_id,directory_key);
CREATE INDEX endpoint_device_name_idx ON endpoint_device_index(lower(data->>'name'),endpoint_id);
CREATE TABLE endpoint_inventory_links(row_id bigint PRIMARY KEY REFERENCES source_device_profiles(row_id) ON DELETE CASCADE,tenant_id text NOT NULL,source_id text NOT NULL,inventory_id text NOT NULL,endpoint_id text NOT NULL,directory_key text NOT NULL);
CREATE INDEX endpoint_inventory_key_idx ON endpoint_inventory_links(tenant_id,directory_key);
CREATE INDEX endpoint_inventory_device_idx ON endpoint_inventory_links(tenant_id,endpoint_id);
CREATE INDEX endpoint_inventory_source_idx ON endpoint_inventory_links(source_id,tenant_id,inventory_id);
CREATE INDEX source_device_directory_key_idx ON source_device_profiles(tenant_id,public.endpoint_directory_key(source_id,data,row_id)) WHERE collection='Resources' AND retired_at IS NULL;
CREATE TRIGGER endpoint_directory_key AFTER INSERT OR UPDATE OR DELETE ON source_device_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_directory_key();
DO $backfill$ DECLARE r record; BEGIN
 FOR r IN SELECT DISTINCT tenant_id,public.endpoint_directory_key(source_id,data,row_id) k FROM source_device_profiles WHERE collection='Resources' AND source_id='entra_devices' AND retired_at IS NULL LOOP
  PERFORM public.refresh_endpoint_directory_key(current_schema(),left('source_device_profiles',length('source_device_profiles')-length('source_'||'device_profiles')),r.tenant_id,r.k);
 END LOOP;
END $backfill$;
ANALYZE endpoint_device_index; ANALYZE endpoint_inventory_links;
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\mendpoint_device_index\M',quote_ident(t.prefix || '_endpoint_device_index'),'g'),'\mendpoint_inventory_links\M',quote_ident(t.prefix || '_endpoint_inventory_links'),'g'),'\mendpoint_device_identity_idx\M',quote_ident(t.prefix || '_endpoint_device_identity_idx'),'g'),'\mendpoint_device_key_idx\M',quote_ident(t.prefix || '_endpoint_device_key_idx'),'g'),'\mendpoint_device_name_idx\M',quote_ident(t.prefix || '_endpoint_device_name_idx'),'g'),'\mendpoint_inventory_key_idx\M',quote_ident(t.prefix || '_endpoint_inventory_key_idx'),'g'),'\mendpoint_inventory_device_idx\M',quote_ident(t.prefix || '_endpoint_inventory_device_idx'),'g'),'\mendpoint_inventory_source_idx\M',quote_ident(t.prefix || '_endpoint_inventory_source_idx'),'g'),'\msource_device_directory_key_idx\M',quote_ident(t.prefix || '_source_device_directory_key_idx'),'g'),'\msource_device_profiles\M',quote_ident(t.prefix || '_source_device_profiles'),'g');
  END IF;
 END LOOP;
END $migration$;
