-- Replace shared runtime functions only. No history rewrite, backfill or checkpoint reset.
CREATE OR REPLACE FUNCTION public.refresh_endpoint_directory_key(sch text,p text,t text,k text) RETURNS void LANGUAGE plpgsql AS $fn$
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

CREATE OR REPLACE FUNCTION public.maintain_endpoint_software_device() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('endpoint_device_index'));r record; BEGIN
 -- Software carries only device identity/name. Other device attributes do not
 -- invalidate installations or release counters; link changes have their own trigger.
 IF TG_OP='UPDATE' AND (OLD.tenant_id,OLD.endpoint_id,OLD.data->>'name') IS NOT DISTINCT FROM (NEW.tenant_id,NEW.endpoint_id,NEW.data->>'name') THEN RETURN NULL; END IF;
 FOR r IN EXECUTE format('SELECT * FROM %I.%I WHERE tenant_id=$1 AND endpoint_id=$2 ORDER BY source_id,inventory_id',TG_TABLE_SCHEMA,p||'endpoint_inventory_links') USING NEW.tenant_id,NEW.endpoint_id LOOP
  PERFORM public.refresh_endpoint_inventory_software(TG_TABLE_SCHEMA,p,r.tenant_id,r.source_id,r.inventory_id,r.row_id);
 END LOOP;
 RETURN NULL;
END $fn$;
