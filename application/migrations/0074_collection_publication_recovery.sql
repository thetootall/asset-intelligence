-- Preserve duplicate identity observations and bound endpoint summary refresh work.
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
  EXECUTE format('WITH reduced AS MATERIALIZED (
   SELECT c.identity_key,c.identity,
   (array_agg(c.data ORDER BY part.object_id,c.ordinal))[1] || jsonb_build_object(
   ''Connections'',sum((c.data->>''Connections'')::numeric),''ObservationCount'',sum((c.data->>''ObservationCount'')::numeric),
   ''FirstSeen'',min(c.data->>''FirstSeen''),''LastSeen'',max(c.data->>''LastSeen''),''SummaryId'',c.identity_key) AS data
   FROM %I.%I c JOIN %I.%I part ON part.row_id=c.row_id
   WHERE c.identity_key=ANY($3) AND part.tenant_id=$1 AND part.source_id=$2 AND part.active
   AND ($2=''shadow_ai'' OR part.window_end>$4)
   GROUP BY c.identity_key,c.identity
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

CREATE OR REPLACE FUNCTION public.sync_endpoint_partition(s text,p text,rid bigint,src text,tenant text,obj text,payload jsonb,live boolean,refresh boolean) RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE old_keys text[]; new_keys text[]; kind text; previous record; old_start timestamptz; new_start timestamptz; affected_keys text[];
BEGIN
 kind := CASE WHEN src='shadow_ai' THEN 'Legacy' ELSE coalesce(payload->>'Kind','') END;
 EXECUTE format('SELECT * FROM %I.%I WHERE row_id=$1',s,p||'source_endpoint_partitions') INTO previous USING rid;
 IF kind='Manifest' OR previous.kind='Manifest' THEN
  EXECUTE format('SELECT window_start FROM %I.%I WHERE tenant_id=$1 AND source_id=$2 AND kind=''Manifest'' AND active ORDER BY object_id LIMIT 1',s,p||'source_endpoint_partitions') INTO old_start USING tenant,src;
 END IF;
 EXECUTE format('SELECT array_agg(identity_key) FROM %I.%I WHERE row_id=$1',s,p||'source_endpoint_contributions') INTO old_keys USING rid;
 -- Replace only this partition's derived contributions, in its source transaction.
 EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1',s,p||'source_endpoint_contributions') USING rid;
 EXECUTE format('INSERT INTO %I.%I(row_id,source_id,tenant_id,object_id,kind,window_start,window_end,active)
 VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT(row_id) DO UPDATE SET source_id=EXCLUDED.source_id,tenant_id=EXCLUDED.tenant_id,object_id=EXCLUDED.object_id,kind=EXCLUDED.kind,window_start=EXCLUDED.window_start,window_end=EXCLUDED.window_end,active=EXCLUDED.active',s,p||'source_endpoint_partitions')
 USING rid,src,tenant,obj,kind,(payload->>'WindowStart')::timestamptz,(payload->>'WindowEnd')::timestamptz,live;
 IF kind IN ('Day','Legacy') THEN
  EXECUTE format('INSERT INTO %I.%I(row_id,identity_key,identity,ordinal,data)
  WITH rows AS MATERIALIZED (SELECT e,n,public.endpoint_identity(e) identity FROM jsonb_array_elements(coalesce($2->''Endpoint'',''[]'')) WITH ORDINALITY AS a(e,n))
  SELECT $1,md5(jsonb_build_array($3::text,$4::text,identity)::text),identity,min(n),
  (array_agg(e ORDER BY n))[1] || jsonb_build_object(''Connections'',sum(coalesce((e->>''Connections'')::numeric,0)),''ObservationCount'',count(*),''FirstSeen'',min(e->>''FirstSeen''),''LastSeen'',max(e->>''LastSeen''))
  FROM rows GROUP BY identity',s,p||'source_endpoint_contributions') USING rid,payload,src,tenant;
  EXECUTE format('SELECT array_agg(identity_key) FROM %I.%I WHERE row_id=$1',s,p||'source_endpoint_contributions') INTO new_keys USING rid;
  -- Grouping by key AND full identity makes hash collisions fail during the
  -- summary upsert. No all-history collision scan per partition is necessary.
 END IF;
 IF refresh THEN
  IF previous.row_id IS NOT NULL AND (previous.source_id<>src OR previous.tenant_id<>tenant) THEN
   PERFORM public.refresh_endpoint_summaries(s,p,previous.source_id,previous.tenant_id,old_keys);
  END IF;
  IF kind='Manifest' OR previous.kind='Manifest' THEN
   EXECUTE format('SELECT window_start FROM %I.%I WHERE tenant_id=$1 AND source_id=$2 AND kind=''Manifest'' AND active ORDER BY object_id LIMIT 1',s,p||'source_endpoint_partitions') INTO new_start USING tenant,src;
   IF old_start IS DISTINCT FROM new_start THEN
    -- Only identities in intervals crossing the reporting boundary can change.
    -- All raw observations and older contributions remain retained.
    EXECUTE format('SELECT array_agg(DISTINCT c.identity_key) FROM %I.%I part JOIN %I.%I c ON c.row_id=part.row_id WHERE part.tenant_id=$1 AND part.source_id=$2 AND part.active AND ((part.window_end>$3) IS TRUE) IS DISTINCT FROM ((part.window_end>$4) IS TRUE)',s,p||'source_endpoint_partitions',s,p||'source_endpoint_contributions') INTO affected_keys USING tenant,src,old_start,new_start;
   END IF;
   PERFORM public.refresh_endpoint_summaries(s,p,src,tenant,coalesce(old_keys,'{}')||coalesce(new_keys,'{}')||coalesce(affected_keys,'{}'));
  ELSE
   PERFORM public.refresh_endpoint_summaries(s,p,src,tenant,coalesce(old_keys,'{}')||coalesce(new_keys,'{}'));
  END IF;
 END IF;
END $fn$;


CREATE OR REPLACE FUNCTION public.maintain_identity_index() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records')); profile jsonb;
BEGIN
 IF NEW.collection='Resources' AND NEW.data->>'Kind'='Day' THEN
  EXECUTE format('INSERT INTO %I.%I(row_id,source_id,tenant_id,object_id,metadata,payload_hash,retired_at) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(row_id) DO UPDATE SET metadata=EXCLUDED.metadata,payload_hash=EXCLUDED.payload_hash,retired_at=EXCLUDED.retired_at',TG_TABLE_SCHEMA,p||'source_interval_index')
   USING NEW.row_id,NEW.source_id,NEW.tenant_id,NEW.object_id,NEW.data-'Events',md5(NEW.data::text),NEW.retired_at;
 ELSIF NEW.collection='IdentityEvents' THEN
  SELECT jsonb_object_agg(key,value) INTO profile FROM jsonb_each(NEW.data) WHERE key=ANY(ARRAY['Id','SourceTable','DuplicateOrdinal','Query','QueryType','QueryTarget','AccountDisplayName','TargetAccountUpn','Timestamp','ActionType','LogonType','Protocol','ReportId','AccountDomain','AccountName','AccountSid','AccountUpn','AccountObjectId','DeviceName','DeviceType','IPAddress','Port','DestinationDeviceName','DestinationIPAddress','DestinationPort','TargetDeviceName','TargetAccountDisplayName','FailureReason','Application','Location','ISP','KerberosType','SPN','ErrorText','EncryptionType','EventCount','SourceOS','SourceOSVersion','KdcOptions','TargetDevice','TicketAuthTime','TicketStartTime','TicketEndTime','WindowStart','WindowEnd']);
  EXECUTE format('INSERT INTO %I.%I(row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,event_time,event_count,data,retired_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) ON CONFLICT(row_id) DO UPDATE SET event_time=EXCLUDED.event_time,event_count=EXCLUDED.event_count,data=EXCLUDED.data,retired_at=EXCLUDED.retired_at',TG_TABLE_SCHEMA,p||'source_identity_events')
   USING NEW.row_id,NEW.source_id,NEW.collection,NEW.tenant_id,NEW.object_id,NEW.parent_id,NEW.ordinal,(NEW.data->>'Timestamp')::timestamptz,(NEW.data->>'EventCount')::bigint,profile,NEW.retired_at;
 END IF;
 RETURN NULL;
END $fn$;
