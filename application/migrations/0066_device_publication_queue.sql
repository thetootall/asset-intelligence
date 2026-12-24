-- Defer repeated projections and shared counters only inside a device transaction.
-- No evidence backfill, deletion or checkpoint reset. Existing callers stay immediate.
ALTER FUNCTION public.refresh_endpoint_installation(text,text,text,text) RENAME TO refresh_endpoint_installation_immediate;
CREATE FUNCTION public.refresh_endpoint_installation(sch text,p text,t text,k text) RETURNS void LANGUAGE plpgsql AS $fn$
BEGIN
 IF k IS NULL THEN RETURN; END IF;
 IF current_setting('sam.device_publication_scope',true)=sch||'.'||p THEN
  INSERT INTO pg_temp.sam_device_installations(tenant_id,installation_id) VALUES(t,k) ON CONFLICT DO NOTHING;
 ELSE
  PERFORM public.refresh_endpoint_installation_immediate(sch,p,t,k);
 END IF;
END $fn$;

CREATE FUNCTION public.begin_device_publication(sch text,p text) RETURNS void LANGUAGE plpgsql AS $fn$
BEGIN
 CREATE TEMP TABLE IF NOT EXISTS sam_device_counts(source_id text,name text,n bigint NOT NULL DEFAULT 0,columns jsonb NOT NULL DEFAULT '[]',PRIMARY KEY(source_id,name)) ON COMMIT DELETE ROWS;
 CREATE TEMP TABLE IF NOT EXISTS sam_device_installations(tenant_id text,installation_id text,PRIMARY KEY(tenant_id,installation_id)) ON COMMIT DELETE ROWS;
 PERFORM set_config('sam.device_publication_scope',sch||'.'||p,true);
END $fn$;

CREATE FUNCTION public.finish_device_publication(sch text,p text) RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE r record;
BEGIN
 IF current_setting('sam.device_publication_scope',true) IS DISTINCT FROM sch||'.'||p THEN RAISE EXCEPTION 'Device publication scope mismatch'; END IF;
 -- Only final shared bookkeeping is serialized. Independent evidence writes and
 -- their device-local projections run before this lock. Avoid cross-device
 -- release lock inversion when applications occur in different inventory orders.
 PERFORM pg_advisory_xact_lock(hashtextextended(sch||p,966));
 FOR r IN SELECT * FROM pg_temp.sam_device_counts ORDER BY source_id,name LOOP
  EXECUTE format('INSERT INTO %I.%I AS c(source_id,name,count,columns) SELECT $1,$2,$3,$4 WHERE EXISTS(SELECT 1 FROM %I.%I WHERE id=$1) ON CONFLICT(source_id,name) DO UPDATE SET count=c.count+EXCLUDED.count,columns=(SELECT coalesce(jsonb_agg(value ORDER BY value),''[]''::jsonb) FROM (SELECT DISTINCT value FROM jsonb_array_elements(c.columns||EXCLUDED.columns)) f) WHERE EXCLUDED.count<>0 OR NOT c.columns @> EXCLUDED.columns',sch,p||'source_collections',sch,p||'source_documents') USING r.source_id,r.name,r.n,r.columns;
 END LOOP;
 -- Collection registration can enqueue legacy keys, so drain after counters.
 FOR r IN SELECT * FROM pg_temp.sam_device_installations ORDER BY tenant_id,installation_id LOOP
  PERFORM public.refresh_endpoint_installation_immediate(sch,p,r.tenant_id,r.installation_id);
 END LOOP;
 DELETE FROM pg_temp.sam_device_counts;
 DELETE FROM pg_temp.sam_device_installations;
 PERFORM set_config('sam.device_publication_scope','',true);
END $fn$;

-- Aggregate counter changes once per statement, not once per evidence row.
-- TG_TABLE_NAME routes root and tenant tables without relying on search_path.
CREATE OR REPLACE FUNCTION public.maintain_source_counts() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE prefix text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records')); changes text;
BEGIN
 IF TG_OP='INSERT' THEN
  changes := 'SELECT source_id,collection,1::bigint AS delta FROM new_rows WHERE retired_at IS NULL';
 ELSIF TG_OP='DELETE' THEN
  changes := 'SELECT source_id,collection,-1::bigint AS delta FROM old_rows WHERE retired_at IS NULL';
 ELSE
  changes := 'SELECT source_id,collection,1::bigint AS delta FROM new_rows WHERE retired_at IS NULL UNION ALL SELECT source_id,collection,-1::bigint AS delta FROM old_rows WHERE retired_at IS NULL';
 END IF;
 IF current_setting('sam.device_publication_scope',true)=TG_TABLE_SCHEMA||'.'||prefix THEN
  EXECUTE 'INSERT INTO pg_temp.sam_device_counts(source_id,name,n) SELECT source_id,collection,sum(delta) FROM ('||changes||') c GROUP BY source_id,collection HAVING sum(delta)<>0 ON CONFLICT(source_id,name) DO UPDATE SET n=sam_device_counts.n+EXCLUDED.n';
  RETURN NULL;
 END IF;
 EXECUTE format('INSERT INTO %I.%I AS counts(source_id,name,count,columns)
 SELECT c.source_id,c.collection,sum(c.delta),''[]''::jsonb FROM (%s) c
 JOIN %I.%I d ON d.id=c.source_id GROUP BY c.source_id,c.collection HAVING sum(c.delta)<>0 ORDER BY c.source_id,c.collection
 ON CONFLICT(source_id,name) DO UPDATE SET count=counts.count+EXCLUDED.count',
 TG_TABLE_SCHEMA,prefix || 'source_collections',changes,TG_TABLE_SCHEMA,prefix || 'source_documents');
 RETURN NULL;
END $fn$;

CREATE FUNCTION public.record_source_columns(sch text,p text,s text,c text,fields jsonb) RETURNS void LANGUAGE plpgsql AS $fn$
BEGIN
 IF current_setting('sam.device_publication_scope',true)=sch||'.'||p THEN
  INSERT INTO pg_temp.sam_device_counts(source_id,name,columns) VALUES(s,c,fields)
  ON CONFLICT(source_id,name) DO UPDATE SET columns=(SELECT jsonb_agg(value ORDER BY value) FROM (SELECT DISTINCT value FROM jsonb_array_elements(sam_device_counts.columns||EXCLUDED.columns)) f);
 ELSE
  -- Avoid taking a shared row lock when the known column set is unchanged.
  EXECUTE format('INSERT INTO %I.%I AS c(source_id,name,count,columns) SELECT $1,$2,0,$3 WHERE NOT EXISTS(SELECT 1 FROM %I.%I WHERE source_id=$1 AND name=$2 AND columns @> $3) ON CONFLICT(source_id,name) DO UPDATE SET columns=(SELECT jsonb_agg(value ORDER BY value) FROM (SELECT DISTINCT value FROM jsonb_array_elements(c.columns||EXCLUDED.columns)) f) WHERE NOT c.columns @> EXCLUDED.columns',sch,p||'source_collections',sch,p||'source_collections') USING s,c,fields;
 END IF;
END $fn$;

-- Normalized installations own the endpoint catalog after registration.
CREATE OR REPLACE FUNCTION public.maintain_endpoint_software_legacy() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_legacy_software'));r record;t text;s text;normalized boolean; BEGIN
 FOR r IN SELECT DISTINCT row_id,k FROM (
 SELECT OLD.row_id,OLD.data->>'installation_id' k WHERE TG_OP<>'INSERT'
 UNION ALL SELECT NEW.row_id,NEW.data->>'installation_id' WHERE TG_OP<>'DELETE'
 ) changes WHERE k IS NOT NULL ORDER BY row_id,k LOOP
  EXECUTE format('SELECT tenant_id,source_id FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_device_profiles') INTO t,s USING r.row_id;
  EXECUTE format('SELECT EXISTS(SELECT 1 FROM %I.%I WHERE source_id=$1 AND name=''SoftwareInstallations'')',TG_TABLE_SCHEMA,p||'source_collections') INTO normalized USING s;
  IF t IS NOT NULL AND NOT normalized THEN PERFORM public.refresh_endpoint_installation(TG_TABLE_SCHEMA,p,t,r.k); END IF;
 END LOOP;
 RETURN NULL;
END $fn$;
