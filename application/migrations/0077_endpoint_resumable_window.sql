-- DSUS Defender Endpoint nightly publication only.  Other sources and tenant
-- storage keep the ordinary projection trigger. Work is private to a run.
CREATE TABLE collection.endpoint_window_work (
 run_id uuid PRIMARY KEY REFERENCES collection.runs(id) ON DELETE CASCADE,
 tenant_id text NOT NULL, window_start timestamptz NOT NULL,
 partition_fingerprint text NOT NULL, applied boolean NOT NULL DEFAULT false
);
CREATE TABLE collection.endpoint_window_keys (
 run_id uuid NOT NULL REFERENCES collection.endpoint_window_work(run_id) ON DELETE CASCADE,
 identity_key text NOT NULL, prepared boolean NOT NULL DEFAULT false,
 identity jsonb, data jsonb,
 PRIMARY KEY (run_id,identity_key),
 CHECK ((identity IS NULL) = (data IS NULL))
);
CREATE INDEX endpoint_window_pending_idx
 ON collection.endpoint_window_keys(run_id,identity_key) WHERE NOT prepared;

-- Partition rows are rewritten by the projection trigger whenever their
-- contributions change. Use tuple versions rather than re-reading large JSON.
CREATE FUNCTION public.endpoint_partition_fingerprint(owner_tenant text) RETURNS text
LANGUAGE sql STABLE AS $fn$
 SELECT md5(coalesce(string_agg(row_id::text||':'||xmin::text,',' ORDER BY row_id),''))
 FROM public.source_endpoint_partitions
 WHERE tenant_id=owner_tenant AND source_id='defender_endpoint'
$fn$;

CREATE FUNCTION public.init_endpoint_window(work_run uuid,owner_tenant text,new_start timestamptz)
RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE fingerprint text; old_start timestamptz; work record;
BEGIN
 SELECT * INTO work FROM collection.endpoint_window_work WHERE run_id=work_run FOR UPDATE;
 fingerprint := public.endpoint_partition_fingerprint(owner_tenant);
 IF work.run_id IS NOT NULL THEN
  IF work.tenant_id IS DISTINCT FROM owner_tenant OR work.window_start IS DISTINCT FROM new_start THEN
   RAISE EXCEPTION 'Endpoint pending window differs from retained publication';
  END IF;
  IF work.partition_fingerprint=fingerprint THEN RETURN; END IF;
  -- Out-of-band correction: recalculate, never apply stale derived summaries.
  DELETE FROM collection.endpoint_window_work WHERE run_id=work_run;
 END IF;
 SELECT window_start INTO old_start FROM public.source_endpoint_partitions
 WHERE tenant_id=owner_tenant AND source_id='defender_endpoint' AND kind='Manifest' AND active
 ORDER BY object_id LIMIT 1;
 INSERT INTO collection.endpoint_window_work(run_id,tenant_id,window_start,partition_fingerprint)
 VALUES(work_run,owner_tenant,new_start,fingerprint);
 INSERT INTO collection.endpoint_window_keys(run_id,identity_key)
 SELECT DISTINCT work_run,c.identity_key
 FROM public.source_endpoint_partitions p JOIN public.source_endpoint_contributions c USING(row_id)
 WHERE p.tenant_id=owner_tenant AND p.source_id='defender_endpoint' AND p.active
 AND (((p.window_end>old_start) IS TRUE) IS DISTINCT FROM ((p.window_end>new_start) IS TRUE));
END $fn$;

CREATE FUNCTION public.prepare_endpoint_window(work_run uuid) RETURNS integer LANGUAGE plpgsql AS $fn$
DECLARE work collection.endpoint_window_work%ROWTYPE; keys text[];
BEGIN
 SELECT * INTO STRICT work FROM collection.endpoint_window_work WHERE run_id=work_run FOR UPDATE;
 SELECT array_agg(identity_key) INTO keys FROM (
  SELECT identity_key FROM collection.endpoint_window_keys
  WHERE run_id=work_run AND NOT prepared ORDER BY identity_key LIMIT 500
 ) pending;
 IF keys IS NULL THEN RETURN 0; END IF;
 WITH candidates AS MATERIALIZED (
  SELECT c.identity_key,c.identity,c.data,c.ordinal,p.object_id
  FROM public.source_endpoint_contributions c JOIN public.source_endpoint_partitions p USING(row_id)
  WHERE c.identity_key=ANY(keys) AND p.tenant_id=work.tenant_id
    AND p.source_id='defender_endpoint' AND p.active AND p.window_end>work.window_start
 ), reduced AS (
  SELECT identity_key,identity,
   (array_agg(data ORDER BY object_id,ordinal))[1] || jsonb_build_object(
    'Connections',sum((data->>'Connections')::numeric),'ObservationCount',sum((data->>'ObservationCount')::numeric),
    'FirstSeen',min(data->>'FirstSeen'),'LastSeen',max(data->>'LastSeen'),'SummaryId',identity_key) AS data
  FROM candidates GROUP BY identity_key,identity
 )
 INSERT INTO collection.endpoint_window_keys(run_id,identity_key,prepared,identity,data)
 SELECT work_run,needed.identity_key,true,r.identity,r.data
 FROM unnest(keys) needed(identity_key) LEFT JOIN reduced r USING(identity_key)
 ON CONFLICT (run_id,identity_key) DO UPDATE SET prepared=true,identity=EXCLUDED.identity,data=EXCLUDED.data;
 -- Two typed identities for the same hash cause the upsert to fail closed.
 RETURN cardinality(keys);
END $fn$;

CREATE FUNCTION public.apply_endpoint_window(work_run uuid,owner_tenant text) RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE work collection.endpoint_window_work%ROWTYPE;
BEGIN
 SELECT * INTO STRICT work FROM collection.endpoint_window_work WHERE run_id=work_run FOR UPDATE;
 -- Standard collectors hold the per-source publish lock. This brief lock also
 -- fences out-of-band derived partition writes while validating and cutting over.
 LOCK TABLE public.source_endpoint_partitions IN SHARE ROW EXCLUSIVE MODE;
 IF work.tenant_id IS DISTINCT FROM owner_tenant
  OR work.partition_fingerprint IS DISTINCT FROM public.endpoint_partition_fingerprint(owner_tenant)
  OR EXISTS(SELECT 1 FROM collection.endpoint_window_keys WHERE run_id=work_run AND NOT prepared) THEN
  RAISE EXCEPTION 'Endpoint window preparation is incomplete or stale; resume retained publication';
 END IF;
 INSERT INTO public.source_endpoint_summaries AS target(tenant_id,source_id,identity_key,identity,data,active)
 SELECT owner_tenant,'defender_endpoint',identity_key,identity,data,true
 FROM collection.endpoint_window_keys WHERE run_id=work_run AND identity IS NOT NULL
 ON CONFLICT(tenant_id,source_id,identity_key) DO UPDATE SET
  identity=public.same_endpoint_identity(target.identity,EXCLUDED.identity),data=EXCLUDED.data,active=true
 WHERE target.identity IS DISTINCT FROM EXCLUDED.identity OR target.data IS DISTINCT FROM EXCLUDED.data OR NOT target.active;
 UPDATE public.source_endpoint_summaries s SET active=false
 FROM collection.endpoint_window_keys k WHERE k.run_id=work_run AND k.identity IS NULL
 AND s.tenant_id=owner_tenant AND s.source_id='defender_endpoint' AND s.identity_key=k.identity_key AND s.active;
 UPDATE collection.endpoint_window_work SET applied=true WHERE run_id=work_run;
 PERFORM set_config('sam.endpoint_window_run',work_run::text,true);
END $fn$;

CREATE OR REPLACE FUNCTION public.maintain_endpoint_projection() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records'));
BEGIN
 IF TG_OP='DELETE' THEN
  IF OLD.collection='Resources' AND (OLD.source_id='defender_endpoint' OR (OLD.source_id='shadow_ai' AND OLD.object_id='shadow_ai')) THEN
   EXECUTE format('UPDATE %I.%I SET active=false WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_endpoint_partitions') USING OLD.row_id;
   PERFORM public.refresh_endpoint_summaries(TG_TABLE_SCHEMA,p,OLD.source_id,OLD.tenant_id,NULL);
  END IF;
  RETURN OLD;
 ELSIF NEW.collection='Resources' AND (NEW.source_id='defender_endpoint' OR (NEW.source_id='shadow_ai' AND NEW.object_id='shadow_ai')) THEN
  IF TG_OP='UPDATE' AND NEW.data IS NOT DISTINCT FROM OLD.data AND NEW.retired_at IS NOT DISTINCT FROM OLD.retired_at AND NEW.object_id=OLD.object_id AND NEW.tenant_id=OLD.tenant_id AND NEW.source_id=OLD.source_id THEN RETURN NULL; END IF;
  IF TG_TABLE_SCHEMA='public' AND p='' AND NEW.source_id='defender_endpoint'
   AND NEW.object_id='000-manifest' AND NEW.data->>'Kind'='Manifest' AND NEW.retired_at IS NULL
   AND EXISTS(SELECT 1 FROM collection.endpoint_window_work
    WHERE run_id=nullif(current_setting('sam.endpoint_window_run',true),'')::uuid
    AND tenant_id=NEW.tenant_id AND window_start=(NEW.data->>'WindowStart')::timestamptz AND applied) THEN
   -- Summaries were already applied inside this same transaction.
   PERFORM public.sync_endpoint_partition(TG_TABLE_SCHEMA,p,NEW.row_id,NEW.source_id,NEW.tenant_id,NEW.object_id,NEW.data,true,false);
  ELSE
  PERFORM public.sync_endpoint_partition(TG_TABLE_SCHEMA,p,NEW.row_id,NEW.source_id,NEW.tenant_id,NEW.object_id,NEW.data,NEW.retired_at IS NULL,true);
  END IF;
 END IF;
 RETURN NULL;
END $fn$;

