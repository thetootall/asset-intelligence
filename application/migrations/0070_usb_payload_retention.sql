-- Additive USB payload storage. No source/history rewrites or collection replay.
CREATE TABLE source_usb_payloads (
 tenant_id text NOT NULL, hash text NOT NULL CHECK(length(hash)=64),
 payload jsonb NOT NULL CHECK(jsonb_typeof(payload)='object'),
 PRIMARY KEY(tenant_id,hash)
);
ALTER TABLE source_hardware_contributions ADD COLUMN event_count bigint;
CREATE FUNCTION public.usb_hardware_ids(items jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT coalesce(jsonb_agg(DISTINCT v ORDER BY v),'[]'::jsonb)
 FROM jsonb_array_elements(items) a CROSS JOIN LATERAL
 jsonb_array_elements(CASE WHEN jsonb_typeof(a)='array' THEN a ELSE '[]'::jsonb END) v
 WHERE jsonb_typeof(v)='string'
$fn$;
CREATE OR REPLACE FUNCTION public.hardware_identity(source text,object_id text,body jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT CASE WHEN source='defender_peripherals' THEN jsonb_build_object(
 'DeviceId',body->'DeviceId','PeripheralId',coalesce(nullif(body->>'PeripheralId',''),object_id),
 'Model',body->'Model','SerialNumber',body->'SerialNumber','Class',body->'Class','Description',body->'Description') ||
 CASE WHEN body ? 'PayloadHash' THEN jsonb_build_object(
 'PayloadHash',body->'PayloadHash','ActionType',body->'ActionType','MediaName',body->'MediaName',
 'VendorIds',body->'VendorIds','VendorId',body->'VendorId','ProductId',body->'ProductId',
 'BusType',body->'BusType','ClassGuid',body->'ClassGuid','Manufacturer',body->'Manufacturer') ELSE '{}'::jsonb END
 WHEN source='defender_software_evidence' THEN jsonb_build_object(
 'DeviceId',body->'DeviceId','FileName',body->'FileName','FolderPath',body->'FolderPath',
 'SHA1',body->'SHA1','SHA256',body->'SHA256','ProcessVersionInfoCompanyName',body->'ProcessVersionInfoCompanyName',
 'ProcessVersionInfoProductVersion',body->'ProcessVersionInfoProductVersion',
 'ProcessVersionInfoFileVersion',body->'ProcessVersionInfoFileVersion') END
$fn$;
CREATE OR REPLACE FUNCTION public.refresh_hardware_summary(sch text,p text,k uuid) RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE n bigint; first_at timestamptz; last_at timestamptz; sample bigint; event_total bigint; binary_scope boolean:=false; BEGIN
 IF current_setting('sam.binary_bucket_scope',true)=sch||'.'||p THEN
  EXECUTE format('SELECT source_id=''defender_software_evidence'' FROM %I.%I WHERE id=$1',sch,p||'source_hardware_summaries') INTO binary_scope USING k;
 END IF;
 IF NOT coalesce(binary_scope,false) THEN
  PERFORM pg_advisory_xact_lock(hashtextextended(sch||p||k::text,947));
 END IF;
 EXECUTE format('SELECT count(*),min(first_seen),max(last_seen),min(row_id),CASE WHEN count(*)=count(event_count) THEN sum(event_count) END FROM %I.%I WHERE summary_id=$1 AND active',sch,p||'source_hardware_contributions') INTO n,first_at,last_at,sample,event_total USING k;
 IF n=0 THEN
  EXECUTE format('DELETE FROM %I.%I WHERE id=$1',sch,p||'source_hardware_summaries') USING k;
 ELSE
  EXECUTE format('UPDATE %I.%I SET observations=$2,sample_row_id=$5,data=(data-''FirstSeen''-''LastSeen'')||jsonb_build_object(''FirstSeen'',$3::timestamptz,''LastSeen'',$4::timestamptz)||CASE WHEN source_id=''defender_peripherals'' THEN jsonb_build_object(''ObservationCount'',$6::bigint) ELSE ''{}''::jsonb END WHERE id=$1',sch,p||'source_hardware_summaries') USING k,n,first_at,last_at,sample,event_total;
 END IF;
END $fn$;

CREATE OR REPLACE FUNCTION public.maintain_hardware_record() RETURNS trigger LANGUAGE plpgsql AS $fn$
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
 IF NOT (TG_OP='INSERT' AND NEW.source_id='defender_software_evidence'
   AND current_setting('sam.binary_bucket_scope',true) IS NOT DISTINCT FROM TG_TABLE_SCHEMA||'.'||p) THEN
 PERFORM pg_advisory_xact_lock(hashtextextended(TG_TABLE_SCHEMA||p||x::text,947)) FROM (SELECT DISTINCT v x FROM unnest(ARRAY[previous,k]) v WHERE v IS NOT NULL ORDER BY v) keys;
 END IF;
 IF NEW.retired_at IS NULL THEN
  EXECUTE format('INSERT INTO %I.%I(id,source_id,collection,tenant_id,inventory_id,data,observations,sample_row_id) VALUES($1,$2,$3,$4,$5,$6,0,$7) ON CONFLICT(id) DO NOTHING',TG_TABLE_SCHEMA,p||'source_hardware_summaries')
   USING k,NEW.source_id,NEW.collection,NEW.tenant_id,coalesce(body->>'DeviceId',NEW.parent_id),body,NEW.row_id;
 END IF;
 EXECUTE format('INSERT INTO %I.%I AS target(row_id,summary_id,first_seen,last_seen,active,event_count) VALUES($1,$2,$3,$4,$5,$6)
 ON CONFLICT(row_id) DO UPDATE SET summary_id=EXCLUDED.summary_id,first_seen=EXCLUDED.first_seen,last_seen=EXCLUDED.last_seen,active=EXCLUDED.active,event_count=EXCLUDED.event_count
 WHERE (target.summary_id,target.first_seen,target.last_seen,target.active,target.event_count) IS DISTINCT FROM (EXCLUDED.summary_id,EXCLUDED.first_seen,EXCLUDED.last_seen,EXCLUDED.active,EXCLUDED.event_count)',TG_TABLE_SCHEMA,p||'source_hardware_contributions')
 USING NEW.row_id,k,nullif(NEW.data->>'FirstSeen','')::timestamptz,nullif(NEW.data->>'LastSeen','')::timestamptz,NEW.retired_at IS NULL,nullif(NEW.data->>'ObservationCount','')::bigint;
 RETURN NULL;
END $fn$;

DO $migration$ DECLARE t record; BEGIN
 FOR t IN SELECT lower(code)||'_' AS p FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.p||'source_hardware_contributions')) IS NOT NULL THEN
   EXECUTE format('CREATE TABLE %I.%I(tenant_id text NOT NULL,hash text NOT NULL CHECK(length(hash)=64),payload jsonb NOT NULL CHECK(jsonb_typeof(payload)=''object''),PRIMARY KEY(tenant_id,hash))','public',t.p||'source_usb_payloads');
   EXECUTE format('ALTER TABLE public.%I ADD COLUMN event_count bigint',t.p||'source_hardware_contributions');
  END IF;
 END LOOP;
END $migration$;
