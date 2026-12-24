-- Prepared window summaries remain private until the owning transaction commits.
-- Use keyset batches so each statement touches at most 500 identities. The old
-- function remains compatible with older workers during a rolling deployment.
CREATE FUNCTION public.apply_endpoint_window_batch(work_run uuid,owner_tenant text,after_key text)
RETURNS text LANGUAGE plpgsql AS $fn$
DECLARE work collection.endpoint_window_work%ROWTYPE; keys text[];
BEGIN
 SELECT * INTO STRICT work FROM collection.endpoint_window_work WHERE run_id=work_run FOR UPDATE;
 LOCK TABLE public.source_endpoint_partitions IN SHARE ROW EXCLUSIVE MODE;
 IF work.tenant_id IS DISTINCT FROM owner_tenant
  OR work.partition_fingerprint IS DISTINCT FROM public.endpoint_partition_fingerprint(owner_tenant)
  OR EXISTS(SELECT 1 FROM collection.endpoint_window_keys WHERE run_id=work_run AND NOT prepared) THEN
  RAISE EXCEPTION 'Endpoint window preparation is incomplete or stale; resume retained publication';
 END IF;
 SELECT array_agg(identity_key ORDER BY identity_key) INTO keys FROM (
  SELECT identity_key FROM collection.endpoint_window_keys WHERE run_id=work_run
   AND identity_key>coalesce(after_key,'') ORDER BY identity_key LIMIT 500
 ) page;
 IF keys IS NULL THEN
  UPDATE collection.endpoint_window_work SET applied=true WHERE run_id=work_run;
  PERFORM set_config('sam.endpoint_window_run',work_run::text,true);
  RETURN NULL;
 END IF;
 INSERT INTO public.source_endpoint_summaries AS target(tenant_id,source_id,identity_key,identity,data,active)
 SELECT owner_tenant,'defender_endpoint',identity_key,identity,data,true
 FROM collection.endpoint_window_keys WHERE run_id=work_run AND identity_key=ANY(keys) AND identity IS NOT NULL
 ON CONFLICT(tenant_id,source_id,identity_key) DO UPDATE SET
  identity=public.same_endpoint_identity(target.identity,EXCLUDED.identity),data=EXCLUDED.data,active=true
 WHERE target.identity IS DISTINCT FROM EXCLUDED.identity OR target.data IS DISTINCT FROM EXCLUDED.data OR NOT target.active;
 UPDATE public.source_endpoint_summaries s SET active=false
 FROM collection.endpoint_window_keys k WHERE k.run_id=work_run AND k.identity_key=ANY(keys) AND k.identity IS NULL
 AND s.tenant_id=owner_tenant AND s.source_id='defender_endpoint' AND s.identity_key=k.identity_key AND s.active;
 RETURN keys[cardinality(keys)];
END $fn$;
