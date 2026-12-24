-- Keep summary input reads bounded independently of the write plan.
CREATE OR REPLACE FUNCTION public.refresh_endpoint_summaries(s text,p text,src text,tenant text,keys text[]) RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE start_at timestamptz; batch record; key_query text;
BEGIN
 -- Compact identity keys are batched; never join an unindexed all-source
 -- data-modifying CTE against every existing summary in one statement.
 EXECUTE format('SELECT window_start FROM %I.%I WHERE tenant_id=$1 AND source_id=$2 AND kind=''Manifest'' AND active ORDER BY object_id LIMIT 1',s,p||'source_endpoint_partitions') INTO start_at USING tenant,src;
 IF keys IS NULL THEN
  key_query:=format('SELECT c.identity_key FROM %I.%I c JOIN %I.%I part ON part.row_id=c.row_id WHERE part.tenant_id=$1 AND part.source_id=$2 AND part.active UNION SELECT identity_key FROM %I.%I WHERE tenant_id=$1 AND source_id=$2 AND active',s,p||'source_endpoint_contributions',s,p||'source_endpoint_partitions',s,p||'source_endpoint_summaries');
 ELSE
  key_query:='SELECT DISTINCT unnest($3::text[]) AS identity_key';
 END IF;
 FOR batch IN EXECUTE 'SELECT array_agg(identity_key ORDER BY identity_key) AS keys FROM (SELECT identity_key,(row_number() OVER(ORDER BY identity_key)-1)/500 AS bucket FROM ('||key_query||') identities) numbered GROUP BY bucket ORDER BY bucket' USING tenant,src,keys LOOP
  -- Materialize the bounded read before grouping. Otherwise the write plan can
  -- prefer key-ordered heap lookups for incremental sort, turning each batch
  -- into thousands of scattered disk reads across retained contributions.
  EXECUTE format('WITH candidates AS MATERIALIZED (
   SELECT c.identity_key,c.identity,c.data,c.ordinal,part.object_id
   FROM %I.%I c JOIN %I.%I part ON part.row_id=c.row_id
   WHERE c.identity_key=ANY($3) AND part.tenant_id=$1 AND part.source_id=$2 AND part.active
   AND ($2=''shadow_ai'' OR part.window_end>$4)
  ), reduced AS MATERIALIZED (
   SELECT identity_key,identity,
   (array_agg(data ORDER BY object_id,ordinal))[1] || jsonb_build_object(
   ''Connections'',sum((data->>''Connections'')::numeric),''ObservationCount'',sum((data->>''ObservationCount'')::numeric),
   ''FirstSeen'',min(data->>''FirstSeen''),''LastSeen'',max(data->>''LastSeen''),''SummaryId'',identity_key) AS data
   FROM candidates GROUP BY identity_key,identity
  ), written AS (
   INSERT INTO %I.%I AS target(tenant_id,source_id,identity_key,identity,data,active)
   SELECT $1,$2,identity_key,identity,data,true FROM reduced
   ON CONFLICT(tenant_id,source_id,identity_key) DO UPDATE SET identity=public.same_endpoint_identity(target.identity,EXCLUDED.identity),data=EXCLUDED.data,active=true
   WHERE target.identity IS DISTINCT FROM EXCLUDED.identity OR target.data IS DISTINCT FROM EXCLUDED.data OR NOT target.active
   RETURNING identity_key
  ) UPDATE %I.%I target SET active=false WHERE tenant_id=$1 AND source_id=$2 AND identity_key=ANY($3) AND active
   AND NOT EXISTS(SELECT 1 FROM reduced WHERE reduced.identity_key=target.identity_key)',
   s,p||'source_endpoint_contributions',s,p||'source_endpoint_partitions',s,p||'source_endpoint_summaries',s,p||'source_endpoint_summaries') USING tenant,src,batch.keys,start_at;
 END LOOP;
END $fn$;

