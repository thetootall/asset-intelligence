-- Lock maintenance only; no evidence, index rebuild, cursor or history changes.
-- The binary publisher holds the source publication lock, then one device-bucket
-- transaction lock. Devices belong to one upstream bucket, so no other worker
-- can change their binary summaries concurrently. Avoid one advisory lock per
-- binary (four large partitions can otherwise exhaust PostgreSQL shared memory).
-- Other sources, imports, updates and ordinary callers retain per-identity locks.
CREATE FUNCTION public.lock_binary_bucket(sch text,p text,bucket integer) RETURNS void LANGUAGE plpgsql AS $fn$
BEGIN
 IF bucket<0 OR bucket>=16 THEN RAISE EXCEPTION 'Invalid binary bucket'; END IF;
 PERFORM pg_advisory_xact_lock(hashtextextended(sch||p||':binary-bucket:'||bucket::text,1947));
 PERFORM set_config('sam.binary_bucket_scope',sch||'.'||p,true);
END $fn$;

CREATE OR REPLACE FUNCTION public.refresh_hardware_summary(sch text,p text,k uuid) RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE n bigint; first_at timestamptz; last_at timestamptz; sample bigint; binary_scope boolean:=false; BEGIN
 IF current_setting('sam.binary_bucket_scope',true)=sch||'.'||p THEN
  EXECUTE format('SELECT source_id=''defender_software_evidence'' FROM %I.%I WHERE id=$1',sch,p||'source_hardware_summaries') INTO binary_scope USING k;
 END IF;
 IF NOT coalesce(binary_scope,false) THEN
  PERFORM pg_advisory_xact_lock(hashtextextended(sch||p||k::text,947));
 END IF;
 EXECUTE format('SELECT count(*),min(first_seen),max(last_seen),min(row_id) FROM %I.%I WHERE summary_id=$1 AND active',sch,p||'source_hardware_contributions') INTO n,first_at,last_at,sample USING k;
 IF n=0 THEN
  EXECUTE format('DELETE FROM %I.%I WHERE id=$1',sch,p||'source_hardware_summaries') USING k;
 ELSE
  EXECUTE format('UPDATE %I.%I SET observations=$2,sample_row_id=$5,data=(data-''FirstSeen''-''LastSeen'')||jsonb_build_object(''FirstSeen'',$3::timestamptz,''LastSeen'',$4::timestamptz) WHERE id=$1',sch,p||'source_hardware_summaries') USING k,n,first_at,last_at,sample;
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
 EXECUTE format('INSERT INTO %I.%I AS target(row_id,summary_id,first_seen,last_seen,active) VALUES($1,$2,$3,$4,$5)
 ON CONFLICT(row_id) DO UPDATE SET summary_id=EXCLUDED.summary_id,first_seen=EXCLUDED.first_seen,last_seen=EXCLUDED.last_seen,active=EXCLUDED.active
 WHERE (target.summary_id,target.first_seen,target.last_seen,target.active) IS DISTINCT FROM (EXCLUDED.summary_id,EXCLUDED.first_seen,EXCLUDED.last_seen,EXCLUDED.active)',TG_TABLE_SCHEMA,p||'source_hardware_contributions')
 USING NEW.row_id,k,nullif(NEW.data->>'FirstSeen','')::timestamptz,nullif(NEW.data->>'LastSeen','')::timestamptz,NEW.retired_at IS NULL;
 RETURN NULL;
END $fn$;
