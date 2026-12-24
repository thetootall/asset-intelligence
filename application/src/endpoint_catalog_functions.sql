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
DECLARE e record; n bigint; endpoint text; ni bigint; nd bigint; i jsonb; d jsonb; names text; BEGIN
 IF k IS NULL THEN RETURN; END IF;
 PERFORM pg_advisory_xact_lock(hashtextextended(sch||p||t||k,960));
 EXECUTE format('SELECT count(*),min(object_id) FROM %I.%I WHERE source_id=''entra_devices'' AND collection=''Resources'' AND retired_at IS NULL AND tenant_id=$1 AND public.endpoint_directory_key(source_id,data,row_id)=$2',sch,p||'source_device_profiles') INTO n,endpoint USING t,k;
 -- Keep unchanged links: deleting/reinserting them fans out across every installed
 -- application and retains an advisory lock per installation until commit.
 EXECUTE format('DELETE FROM %I.%I l WHERE l.tenant_id=$1 AND l.directory_key=$2 AND ($3<>1 OR l.endpoint_id IS DISTINCT FROM $4 OR NOT EXISTS(SELECT 1 FROM %I.%I r WHERE r.row_id=l.row_id AND r.tenant_id=$1 AND r.source_id=l.source_id AND r.object_id=l.inventory_id AND r.collection=''Resources'' AND r.retired_at IS NULL AND public.endpoint_directory_key(r.source_id,r.data,r.row_id)=$2))',sch,p||'endpoint_inventory_links',sch,p||'source_device_profiles') USING t,k,n,endpoint;
 EXECUTE format('DELETE FROM %I.%I e WHERE e.tenant_id=$1 AND e.directory_key=$2 AND NOT EXISTS(SELECT 1 FROM %I.%I r WHERE r.row_id=e.row_id AND r.tenant_id=$1 AND r.source_id=''entra_devices'' AND r.collection=''Resources'' AND r.retired_at IS NULL AND public.endpoint_directory_key(r.source_id,r.data,r.row_id)=$2)',sch,p||'endpoint_device_index',sch,p||'source_device_profiles') USING t,k;
 IF n=1 THEN
  EXECUTE format('INSERT INTO %I.%I AS l(row_id,tenant_id,source_id,inventory_id,endpoint_id,directory_key) SELECT r.row_id,r.tenant_id,r.source_id,r.object_id,$3,$2 FROM %I.%I r WHERE r.tenant_id=$1 AND r.source_id IN (''intune_devices'',''defender_devices'') AND r.collection=''Resources'' AND r.retired_at IS NULL AND public.endpoint_directory_key(r.source_id,r.data,r.row_id)=$2 ON CONFLICT(row_id) DO UPDATE SET tenant_id=EXCLUDED.tenant_id,source_id=EXCLUDED.source_id,inventory_id=EXCLUDED.inventory_id,endpoint_id=EXCLUDED.endpoint_id,directory_key=EXCLUDED.directory_key WHERE (l.tenant_id,l.source_id,l.inventory_id,l.endpoint_id,l.directory_key) IS DISTINCT FROM (EXCLUDED.tenant_id,EXCLUDED.source_id,EXCLUDED.inventory_id,EXCLUDED.endpoint_id,EXCLUDED.directory_key)',sch,p||'endpoint_inventory_links',sch,p||'source_device_profiles') USING t,k,endpoint;
 END IF;
 EXECUTE format('SELECT count(*) FILTER(WHERE r.source_id=''intune_devices''),count(*) FILTER(WHERE r.source_id=''defender_devices''),(jsonb_agg(r.data ORDER BY r.object_id) FILTER(WHERE r.source_id=''intune_devices''))->0,(jsonb_agg(r.data ORDER BY r.object_id) FILTER(WHERE r.source_id=''defender_devices''))->0 FROM %I.%I l JOIN %I.%I r ON r.row_id=l.row_id WHERE l.tenant_id=$1 AND l.directory_key=$2',sch,p||'endpoint_inventory_links',sch,p||'source_device_profiles') INTO ni,nd,i,d USING t,k;
 EXECUTE format('SELECT string_agg(DISTINCT coalesce(u->>''userPrincipalName'',u->>''displayName''),'', '' ORDER BY coalesce(u->>''userPrincipalName'',u->>''displayName'')) FROM %I.%I l JOIN %I.%I r ON r.row_id=l.row_id CROSS JOIN LATERAL jsonb_array_elements(coalesce(r.data->''PrimaryUsers'',''[]'')) u WHERE l.tenant_id=$1 AND l.directory_key=$2 AND l.source_id=''intune_devices''',sch,p||'endpoint_inventory_links',sch,p||'source_device_profiles') INTO names USING t,k;
 FOR e IN EXECUTE format('SELECT row_id,object_id,data FROM %I.%I WHERE source_id=''entra_devices'' AND collection=''Resources'' AND retired_at IS NULL AND tenant_id=$1 AND public.endpoint_directory_key(source_id,data,row_id)=$2',sch,p||'source_device_profiles') USING t,k LOOP
  EXECUTE format('INSERT INTO %I.%I AS x(row_id,tenant_id,endpoint_id,directory_key,data) VALUES($1,$2,$3,$4,public.endpoint_device_data($3,$5,$6,$7,$8,$9,$10)) ON CONFLICT(row_id) DO UPDATE SET tenant_id=EXCLUDED.tenant_id,endpoint_id=EXCLUDED.endpoint_id,directory_key=EXCLUDED.directory_key,data=EXCLUDED.data WHERE (x.tenant_id,x.endpoint_id,x.directory_key,x.data) IS DISTINCT FROM (EXCLUDED.tenant_id,EXCLUDED.endpoint_id,EXCLUDED.directory_key,EXCLUDED.data)',sch,p||'endpoint_device_index') USING e.row_id,t,e.object_id,k,e.data,i,d,ni,nd,names;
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
