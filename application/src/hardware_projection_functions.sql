-- Hardware identity excludes observation dates, but never hashes, versions or paths.
CREATE FUNCTION public.legacy_software_rows(source text,object_id text,body jsonb) RETURNS TABLE(slot bigint,data jsonb) LANGUAGE sql IMMUTABLE AS $fn$
 SELECT ordinality,jsonb_build_object('id',md5(jsonb_build_array(source,s->>'id',s->>'version')::text),'release_id',md5(jsonb_build_array(source,s->>'id',s->>'version')::text),
 'installation_id',md5(jsonb_build_array(source,object_id,s->>'id',s->>'version')::text),'name',coalesce(s->>'displayName',s->>'name'),
 'publisher',coalesce(s->>'publisher',s->>'vendor'),'version',s->>'version','platform',s->>'platform','source',source,'source_priority',CASE WHEN source='defender_devices' THEN 1 ELSE 2 END,
 'inventory_id',object_id,'collected_at',body->>'SoftwareCollectedAt','identity_basis','Legacy product association; recollect for detailed evidence')
 FROM jsonb_array_elements(coalesce(body->'InstalledSoftware','[]')) WITH ORDINALITY a(s,ordinality)
$fn$;
CREATE FUNCTION public.device_people(body jsonb) RETURNS TABLE(user_id text,role text) LANGUAGE sql IMMUTABLE AS $fn$
 SELECT DISTINCT lower(u->>'id'),role FROM (SELECT 'user' role,u FROM jsonb_array_elements(coalesce(body->'RegisteredUsers','[]')) u
 UNION ALL SELECT 'owner',u FROM jsonb_array_elements(coalesce(body->'RegisteredOwners','[]')) u) p
 WHERE u->>'@odata.type'='#microsoft.graph.user' AND nullif(u->>'id','') IS NOT NULL
$fn$;
CREATE FUNCTION public.maintain_device_links() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records')); BEGIN
 IF NEW.source_id IN ('intune_devices','defender_devices') AND NEW.collection='Resources' THEN
  EXECUTE format('INSERT INTO %I.%I AS target(row_id,slot,data) SELECT $1,slot,data FROM public.legacy_software_rows($2,$3,$4)
   ON CONFLICT(row_id,slot) DO UPDATE SET data=EXCLUDED.data WHERE target.data IS DISTINCT FROM EXCLUDED.data',TG_TABLE_SCHEMA,p||'source_legacy_software') USING NEW.row_id,NEW.source_id,NEW.object_id,NEW.data;
  EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1 AND slot>jsonb_array_length(coalesce($2->''InstalledSoftware'',''[]''))',TG_TABLE_SCHEMA,p||'source_legacy_software') USING NEW.row_id,NEW.data;
 ELSE
  EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_legacy_software') USING NEW.row_id;
 END IF;
 IF NEW.source_id='entra_devices' AND NEW.collection='Resources' THEN
  EXECUTE format('INSERT INTO %I.%I AS target(row_id,tenant_id,device_id,user_id,role) SELECT $1,$2,$3,user_id,role FROM public.device_people($4)
   ON CONFLICT(row_id,user_id,role) DO UPDATE SET tenant_id=EXCLUDED.tenant_id,device_id=EXCLUDED.device_id WHERE (target.tenant_id,target.device_id) IS DISTINCT FROM (EXCLUDED.tenant_id,EXCLUDED.device_id)',TG_TABLE_SCHEMA,p||'source_device_people') USING NEW.row_id,NEW.tenant_id,NEW.object_id,NEW.data;
  EXECUTE format('DELETE FROM %I.%I p WHERE row_id=$1 AND NOT EXISTS(SELECT 1 FROM public.device_people($2) n WHERE n.user_id=p.user_id AND n.role=p.role)',TG_TABLE_SCHEMA,p||'source_device_people') USING NEW.row_id,NEW.data;
 ELSE
  EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_device_people') USING NEW.row_id;
 END IF;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.hardware_identity(source text,object_id text,body jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT CASE WHEN source='defender_peripherals' THEN jsonb_build_object(
 'DeviceId',body->'DeviceId','PeripheralId',coalesce(nullif(body->>'PeripheralId',''),object_id),
 'Model',body->'Model','SerialNumber',body->'SerialNumber','Class',body->'Class','Description',body->'Description')
 WHEN source='defender_software_evidence' THEN jsonb_build_object(
 'DeviceId',body->'DeviceId','FileName',body->'FileName','FolderPath',body->'FolderPath',
 'SHA1',body->'SHA1','SHA256',body->'SHA256','ProcessVersionInfoCompanyName',body->'ProcessVersionInfoCompanyName',
 'ProcessVersionInfoProductVersion',body->'ProcessVersionInfoProductVersion',
 'ProcessVersionInfoFileVersion',body->'ProcessVersionInfoFileVersion') END
$fn$;
CREATE FUNCTION public.hardware_key(tenant text,source text,object_id text,body jsonb) RETURNS uuid LANGUAGE sql IMMUTABLE AS $fn$
 SELECT md5(jsonb_build_array(tenant,source,public.hardware_identity(source,object_id,body))::text)::uuid
$fn$;
CREATE FUNCTION public.refresh_hardware_summary(sch text,p text,k uuid) RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE n bigint; first_at timestamptz; last_at timestamptz; sample bigint; BEGIN
 PERFORM pg_advisory_xact_lock(hashtextextended(sch||p||k::text,947));
 EXECUTE format('SELECT count(*),min(first_seen),max(last_seen),min(row_id) FROM %I.%I WHERE summary_id=$1 AND active',sch,p||'source_hardware_contributions') INTO n,first_at,last_at,sample USING k;
 IF n=0 THEN
  EXECUTE format('DELETE FROM %I.%I WHERE id=$1',sch,p||'source_hardware_summaries') USING k;
 ELSE
  EXECUTE format('UPDATE %I.%I SET observations=$2,sample_row_id=$5,data=(data-''FirstSeen''-''LastSeen'')||jsonb_build_object(''FirstSeen'',$3::timestamptz,''LastSeen'',$4::timestamptz) WHERE id=$1',sch,p||'source_hardware_summaries') USING k,n,first_at,last_at,sample;
 END IF;
END $fn$;
CREATE FUNCTION public.maintain_hardware_group() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_hardware_contributions')); BEGIN
 IF TG_OP='DELETE' THEN PERFORM public.refresh_hardware_summary(TG_TABLE_SCHEMA,p,OLD.summary_id);
 ELSE
  IF TG_OP='UPDATE' AND OLD.summary_id<>NEW.summary_id THEN PERFORM public.refresh_hardware_summary(TG_TABLE_SCHEMA,p,OLD.summary_id); END IF;
  PERFORM public.refresh_hardware_summary(TG_TABLE_SCHEMA,p,NEW.summary_id);
 END IF;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.maintain_hardware_record() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records')); k uuid; body jsonb; previous uuid; BEGIN
 IF (NEW.source_id='defender_peripherals' AND NEW.collection='Peripherals') OR (NEW.source_id='defender_software_evidence' AND NEW.collection='BinaryEvidence') THEN
  body:=public.hardware_identity(NEW.source_id,NEW.object_id,NEW.data);
 END IF;
 IF body IS NULL THEN
  EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_hardware_contributions') USING NEW.row_id;
  RETURN NULL;
 END IF;
 k:=public.hardware_key(NEW.tenant_id,NEW.source_id,NEW.object_id,NEW.data);
 EXECUTE format('SELECT summary_id FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_hardware_contributions') INTO previous USING NEW.row_id;
 -- Lock both affected identities in a consistent order before publishing metadata.
 PERFORM pg_advisory_xact_lock(hashtextextended(TG_TABLE_SCHEMA||p||x::text,947)) FROM (SELECT DISTINCT v x FROM unnest(ARRAY[previous,k]) v WHERE v IS NOT NULL ORDER BY v) keys;
 IF NEW.retired_at IS NULL THEN
  EXECUTE format('INSERT INTO %I.%I(id,source_id,collection,tenant_id,inventory_id,data,observations,sample_row_id) VALUES($1,$2,$3,$4,$5,$6,0,$7) ON CONFLICT(id) DO NOTHING',TG_TABLE_SCHEMA,p||'source_hardware_summaries')
   USING k,NEW.source_id,NEW.collection,NEW.tenant_id,coalesce(body->>'DeviceId',NEW.parent_id),body,NEW.row_id;
 END IF;
 EXECUTE format('INSERT INTO %I.%I AS target(row_id,summary_id,first_seen,last_seen,active) VALUES($1,$2,$3,$4,$5)
 ON CONFLICT(row_id) DO UPDATE SET summary_id=EXCLUDED.summary_id,first_seen=EXCLUDED.first_seen,last_seen=EXCLUDED.last_seen,active=EXCLUDED.active
 WHERE (target.summary_id,target.first_seen,target.last_seen,target.active) IS DISTINCT FROM (EXCLUDED.summary_id,EXCLUDED.first_seen,EXCLUDED.last_seen,EXCLUDED.active)',TG_TABLE_SCHEMA,p||'source_hardware_contributions')
 USING NEW.row_id,k,nullif(NEW.data->>'FirstSeen','')::timestamptz,nullif(NEW.data->>'LastSeen','')::timestamptz,NEW.retired_at IS NULL;
 RETURN NULL;
END $fn$;
