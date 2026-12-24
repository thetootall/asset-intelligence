-- Private, resumable DSUS Endpoint summary preparation. Published evidence,
-- indexes, audit and the partition receipt still change in one transaction.
CREATE TABLE collection.endpoint_day_work (
 run_id uuid NOT NULL REFERENCES collection.runs(id) ON DELETE CASCADE, object_id text NOT NULL,
 tenant_id text NOT NULL, digest text NOT NULL, payload_hash text NOT NULL,
 fingerprint text NOT NULL, source_row_id bigint, window_start timestamptz,
 window_end timestamptz NOT NULL, prepared_count bigint NOT NULL DEFAULT 0,
 applied boolean NOT NULL DEFAULT false, PRIMARY KEY(run_id,object_id)
);
CREATE TABLE collection.endpoint_day_contributions (
 run_id uuid NOT NULL, object_id text NOT NULL, identity_key text NOT NULL,
 identity jsonb NOT NULL, ordinal bigint NOT NULL, data jsonb NOT NULL,
 PRIMARY KEY(run_id,object_id,identity_key),
 FOREIGN KEY(run_id,object_id) REFERENCES collection.endpoint_day_work ON DELETE CASCADE
);
CREATE TABLE collection.endpoint_day_keys (
 run_id uuid NOT NULL, object_id text NOT NULL, identity_key text NOT NULL,
 prepared boolean NOT NULL DEFAULT false, identity jsonb, data jsonb,
 PRIMARY KEY(run_id,object_id,identity_key),
 FOREIGN KEY(run_id,object_id) REFERENCES collection.endpoint_day_work ON DELETE CASCADE,
 CHECK ((identity IS NULL)=(data IS NULL))
);
CREATE INDEX endpoint_day_pending_idx ON collection.endpoint_day_keys(run_id,object_id,identity_key) WHERE NOT prepared;

CREATE FUNCTION public.init_endpoint_day(work_run uuid,owner_tenant text,obj text,expected_digest text,payload jsonb)
RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE work collection.endpoint_day_work%ROWTYPE; fingerprint text; rid bigint; start_at timestamptz;
BEGIN
 IF payload->>'Kind' IS DISTINCT FROM 'Day' OR jsonb_typeof(payload->'Endpoint') IS DISTINCT FROM 'array' THEN
  RAISE EXCEPTION 'Endpoint day payload is invalid';
 END IF;
 fingerprint:=public.endpoint_partition_fingerprint(owner_tenant);
 SELECT * INTO work FROM collection.endpoint_day_work WHERE run_id=work_run AND object_id=obj FOR UPDATE;
 IF FOUND THEN
  IF work.tenant_id IS DISTINCT FROM owner_tenant OR work.digest IS DISTINCT FROM expected_digest
   OR work.payload_hash IS DISTINCT FROM md5(payload::text) OR work.fingerprint IS DISTINCT FROM fingerprint THEN
   RAISE EXCEPTION 'Endpoint day preparation differs from frozen evidence or accepted generation';
  END IF;
  RETURN;
 END IF;
 SELECT row_id INTO rid FROM public.source_records WHERE source_id='defender_endpoint' AND collection='Resources'
  AND tenant_id=owner_tenant AND object_id=obj AND parent_id='' ORDER BY retired_at NULLS FIRST,row_id LIMIT 1;
 SELECT window_start INTO start_at FROM public.source_endpoint_partitions
  WHERE source_id='defender_endpoint' AND tenant_id=owner_tenant AND kind='Manifest' AND active ORDER BY object_id LIMIT 1;
 INSERT INTO collection.endpoint_day_work(run_id,object_id,tenant_id,digest,payload_hash,fingerprint,source_row_id,window_start,window_end)
 VALUES(work_run,obj,owner_tenant,expected_digest,md5(payload::text),fingerprint,rid,start_at,(payload->>'WindowEnd')::timestamptz);
 INSERT INTO collection.endpoint_day_contributions(run_id,object_id,identity_key,identity,ordinal,data)
 WITH entries AS MATERIALIZED (
  SELECT e,n,public.endpoint_identity(e) identity FROM jsonb_array_elements(payload->'Endpoint') WITH ORDINALITY a(e,n)
 ) SELECT work_run,obj,md5(jsonb_build_array('defender_endpoint'::text,owner_tenant,identity)::text),identity,min(n),
  (array_agg(e ORDER BY n))[1]||jsonb_build_object('Connections',sum(coalesce((e->>'Connections')::numeric,0)),
   'ObservationCount',count(*),'FirstSeen',min(e->>'FirstSeen'),'LastSeen',max(e->>'LastSeen'))
 FROM entries GROUP BY identity;
 INSERT INTO collection.endpoint_day_keys(run_id,object_id,identity_key)
 SELECT work_run,obj,identity_key FROM public.source_endpoint_contributions WHERE row_id=rid
 UNION SELECT work_run,obj,identity_key FROM collection.endpoint_day_contributions WHERE run_id=work_run AND object_id=obj;
END $fn$;

CREATE FUNCTION public.prepare_endpoint_day(work_run uuid,obj text) RETURNS integer LANGUAGE plpgsql AS $fn$
DECLARE work collection.endpoint_day_work%ROWTYPE; keys text[];
BEGIN
 SELECT * INTO STRICT work FROM collection.endpoint_day_work WHERE run_id=work_run AND object_id=obj FOR UPDATE;
 IF work.fingerprint IS DISTINCT FROM public.endpoint_partition_fingerprint(work.tenant_id) THEN
  RAISE EXCEPTION 'Endpoint day accepted generation changed during preparation';
 END IF;
 SELECT array_agg(identity_key) INTO keys FROM (
  SELECT identity_key FROM collection.endpoint_day_keys
  WHERE run_id=work_run AND object_id=obj AND NOT prepared ORDER BY identity_key LIMIT 500
 ) pending;
 IF keys IS NULL THEN RETURN 0; END IF;
 WITH candidates AS MATERIALIZED (
  SELECT c.identity_key,c.identity,c.data,c.ordinal,p.object_id
  FROM public.source_endpoint_contributions c JOIN public.source_endpoint_partitions p USING(row_id)
  WHERE c.identity_key=ANY(keys) AND p.tenant_id=work.tenant_id AND p.source_id='defender_endpoint'
   AND p.active AND p.window_end>work.window_start AND p.row_id IS DISTINCT FROM work.source_row_id
  UNION ALL
  SELECT c.identity_key,c.identity,c.data,c.ordinal,obj
  FROM collection.endpoint_day_contributions c WHERE c.run_id=work_run AND c.object_id=obj
   AND c.identity_key=ANY(keys) AND work.window_end>work.window_start
 ), reduced AS MATERIALIZED (
  SELECT identity_key,identity,(array_agg(data ORDER BY object_id,ordinal))[1]||jsonb_build_object(
   'Connections',sum((data->>'Connections')::numeric),'ObservationCount',sum((data->>'ObservationCount')::numeric),
   'FirstSeen',min(data->>'FirstSeen'),'LastSeen',max(data->>'LastSeen'),'SummaryId',identity_key) data
  FROM candidates GROUP BY identity_key,identity
 ) INSERT INTO collection.endpoint_day_keys(run_id,object_id,identity_key,prepared,identity,data)
 SELECT work_run,obj,k.identity_key,true,r.identity,r.data FROM unnest(keys) k(identity_key) LEFT JOIN reduced r USING(identity_key)
 ON CONFLICT(run_id,object_id,identity_key) DO UPDATE SET prepared=true,identity=EXCLUDED.identity,data=EXCLUDED.data;
 UPDATE collection.endpoint_day_work SET prepared_count=prepared_count+cardinality(keys) WHERE run_id=work_run AND object_id=obj;
 RETURN cardinality(keys);
END $fn$;

CREATE FUNCTION public.apply_endpoint_day(work_run uuid,obj text,rid bigint,owner_tenant text,payload jsonb)
RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE work collection.endpoint_day_work%ROWTYPE;
BEGIN
 SELECT * INTO STRICT work FROM collection.endpoint_day_work WHERE run_id=work_run AND object_id=obj FOR UPDATE;
 LOCK TABLE public.source_endpoint_partitions IN SHARE ROW EXCLUSIVE MODE;
 IF work.tenant_id IS DISTINCT FROM owner_tenant OR work.payload_hash IS DISTINCT FROM md5(payload::text)
  OR (work.source_row_id IS NOT NULL AND work.source_row_id<>rid)
  OR work.fingerprint IS DISTINCT FROM public.endpoint_partition_fingerprint(owner_tenant)
  OR EXISTS(SELECT 1 FROM collection.endpoint_day_keys WHERE run_id=work_run AND object_id=obj AND NOT prepared) THEN
  RAISE EXCEPTION 'Endpoint day preparation is incomplete, stale or differs from published evidence';
 END IF;
 INSERT INTO public.source_endpoint_partitions(row_id,source_id,tenant_id,object_id,kind,window_start,window_end,active)
 VALUES(rid,'defender_endpoint',owner_tenant,obj,'Day',(payload->>'WindowStart')::timestamptz,work.window_end,true)
 ON CONFLICT(row_id) DO UPDATE SET source_id=EXCLUDED.source_id,tenant_id=EXCLUDED.tenant_id,object_id=EXCLUDED.object_id,
  kind=EXCLUDED.kind,window_start=EXCLUDED.window_start,window_end=EXCLUDED.window_end,active=true;
 -- Reconcile only this partition's derived index. Raw facts and revisions are retained.
 DELETE FROM public.source_endpoint_contributions old WHERE old.row_id=rid AND NOT EXISTS(
  SELECT 1 FROM collection.endpoint_day_contributions n WHERE n.run_id=work_run AND n.object_id=obj AND n.identity_key=old.identity_key);
 INSERT INTO public.source_endpoint_contributions AS target(row_id,identity_key,identity,ordinal,data)
 SELECT rid,identity_key,identity,ordinal,data FROM collection.endpoint_day_contributions WHERE run_id=work_run AND object_id=obj
 ON CONFLICT(row_id,identity_key) DO UPDATE SET identity=public.same_endpoint_identity(target.identity,EXCLUDED.identity),ordinal=EXCLUDED.ordinal,data=EXCLUDED.data
 WHERE target.identity IS DISTINCT FROM EXCLUDED.identity OR target.ordinal IS DISTINCT FROM EXCLUDED.ordinal OR target.data IS DISTINCT FROM EXCLUDED.data;
 INSERT INTO public.source_endpoint_summaries AS target(tenant_id,source_id,identity_key,identity,data,active)
 SELECT owner_tenant,'defender_endpoint',identity_key,identity,data,true FROM collection.endpoint_day_keys
 WHERE run_id=work_run AND object_id=obj AND identity IS NOT NULL
 ON CONFLICT(tenant_id,source_id,identity_key) DO UPDATE SET identity=public.same_endpoint_identity(target.identity,EXCLUDED.identity),data=EXCLUDED.data,active=true
 WHERE target.identity IS DISTINCT FROM EXCLUDED.identity OR target.data IS DISTINCT FROM EXCLUDED.data OR NOT target.active;
 UPDATE public.source_endpoint_summaries s SET active=false
 FROM collection.endpoint_day_keys k WHERE k.run_id=work_run AND k.object_id=obj AND k.identity IS NULL
  AND s.tenant_id=owner_tenant AND s.source_id='defender_endpoint' AND s.identity_key=k.identity_key AND s.active;
 UPDATE collection.endpoint_day_work SET applied=true WHERE run_id=work_run AND object_id=obj;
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
   AND NEW.data->>'Kind'='Day' AND NEW.retired_at IS NULL
   AND nullif(current_setting('sam.endpoint_day_run',true),'') IS NOT NULL THEN
   PERFORM public.apply_endpoint_day(current_setting('sam.endpoint_day_run')::uuid,NEW.object_id,NEW.row_id,NEW.tenant_id,NEW.data);
  ELSIF TG_TABLE_SCHEMA='public' AND p='' AND NEW.source_id='defender_endpoint'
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

