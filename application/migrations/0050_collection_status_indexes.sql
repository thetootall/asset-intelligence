CREATE FUNCTION public.legacy_change_objects(old_data jsonb,new_data jsonb)
 RETURNS TABLE(object_id text,change_type text,before_data jsonb,after_data jsonb) LANGUAGE sql IMMUTABLE AS $fn$
 SELECT coalesce(a.v->>'Id',b.v->>'Id'),CASE WHEN b.v IS NULL THEN 'Added' WHEN a.v IS NULL THEN 'Removed' ELSE 'Changed' END,b.v,a.v
 FROM jsonb_array_elements(coalesce(old_data->'Records','[]')) b(v)
 FULL JOIN jsonb_array_elements(coalesce(new_data->'Records','[]')) a(v) ON b.v->>'Id'=a.v->>'Id'
 WHERE (b.v-'PreviousValue'-'ChangeObservedAt') IS DISTINCT FROM (a.v-'PreviousValue'-'ChangeObservedAt')
$fn$;
CREATE FUNCTION public.change_tallies(source text,object_id text,kind text,old_data jsonb,new_data jsonb)
 RETURNS TABLE(change_type text,n bigint) LANGUAGE sql IMMUTABLE AS $fn$
 SELECT kind,1::bigint WHERE NOT(source IN ('entra_soa','exchange_soa') AND object_id=source)
 UNION ALL
 SELECT CASE WHEN b.v IS NULL THEN 'Added' WHEN a.v IS NULL THEN 'Removed' ELSE 'Changed' END,count(*)
 FROM jsonb_array_elements(CASE WHEN source IN ('entra_soa','exchange_soa') AND object_id=source THEN coalesce(old_data->'Records','[]') ELSE '[]'::jsonb END) b(v)
 FULL JOIN jsonb_array_elements(CASE WHEN source IN ('entra_soa','exchange_soa') AND object_id=source THEN coalesce(new_data->'Records','[]') ELSE '[]'::jsonb END) a(v) ON a.v->>'Id'=b.v->>'Id'
 WHERE (b.v-'PreviousValue'-'ChangeObservedAt') IS DISTINCT FROM (a.v-'PreviousValue'-'ChangeObservedAt')
 GROUP BY 1
$fn$;
CREATE FUNCTION public.maintain_change_counts() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('changes')); t record; BEGIN
 IF TG_OP IN ('UPDATE','DELETE') THEN
  FOR t IN SELECT * FROM public.change_tallies(OLD.source_id,OLD.object_id,OLD.change_type,OLD.before_data,OLD.after_data) LOOP
   EXECUTE format('UPDATE %I.%I SET count=count-$4 WHERE run_id=$1 AND source_id=$2 AND change_type=$3',TG_TABLE_SCHEMA,p||'change_counts') USING OLD.run_id,OLD.source_id,t.change_type,t.n;
  END LOOP;
  EXECUTE format('DELETE FROM %I.%I WHERE run_id=$1 AND source_id=$2 AND count=0',TG_TABLE_SCHEMA,p||'change_counts') USING OLD.run_id,OLD.source_id;
  EXECUTE format('DELETE FROM %I.%I WHERE storage_id=$1',TG_TABLE_SCHEMA,p||'change_bundles') USING OLD.id;
  EXECUTE format('DELETE FROM %I.%I WHERE storage_id=$1',TG_TABLE_SCHEMA,p||'change_objects') USING OLD.id;
 END IF;
 IF TG_OP IN ('INSERT','UPDATE') THEN
  FOR t IN SELECT * FROM public.change_tallies(NEW.source_id,NEW.object_id,NEW.change_type,NEW.before_data,NEW.after_data) LOOP
   EXECUTE format('INSERT INTO %I.%I AS target(run_id,source_id,change_type,count) VALUES($1,$2,$3,$4) ON CONFLICT(run_id,source_id,change_type) DO UPDATE SET count=target.count+EXCLUDED.count',TG_TABLE_SCHEMA,p||'change_counts') USING NEW.run_id,NEW.source_id,t.change_type,t.n;
  END LOOP;
  IF NEW.source_id IN ('entra_soa','exchange_soa') AND NEW.object_id=NEW.source_id THEN
   EXECUTE format('INSERT INTO %I.%I(storage_id,run_id,source_id,object_id,change_type,before_data,after_data,created_at) SELECT $1,$2,$3,o.object_id,o.change_type,o.before_data,o.after_data,$6 FROM public.legacy_change_objects($4,$5) o',TG_TABLE_SCHEMA,p||'change_objects') USING NEW.id,NEW.run_id,NEW.source_id,NEW.before_data,NEW.after_data,NEW.created_at;
   EXECUTE format('INSERT INTO %I.%I(storage_id,run_id,source_id,records) VALUES($1,$2,$3,$4)',TG_TABLE_SCHEMA,p||'change_bundles') USING NEW.id,NEW.run_id,NEW.source_id,jsonb_array_length(NEW.after_data->'Records');
  END IF;
 END IF;
 RETURN NULL;
END $fn$;

LOCK TABLE collection.changes IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE collection.change_counts (
 run_id uuid NOT NULL,source_id text NOT NULL,change_type text NOT NULL,count bigint NOT NULL CHECK(count>=0),
 PRIMARY KEY(run_id,source_id,change_type)
);
CREATE TABLE collection.change_bundles (
 storage_id bigint PRIMARY KEY,run_id uuid NOT NULL,source_id text NOT NULL,records integer
);
CREATE TABLE collection.change_objects (
 storage_id bigint NOT NULL REFERENCES collection.changes(id) ON DELETE CASCADE,run_id uuid NOT NULL,source_id text NOT NULL,
 object_id text NOT NULL,change_type text NOT NULL,before_data jsonb,after_data jsonb,created_at timestamptz NOT NULL,
 PRIMARY KEY(storage_id,object_id)
);
CREATE INDEX change_objects_run_idx ON collection.change_objects(run_id,storage_id,object_id);
INSERT INTO collection.change_objects
 SELECT c.id,c.run_id,c.source_id,o.object_id,o.change_type,o.before_data,o.after_data,c.created_at
 FROM collection.changes c CROSS JOIN LATERAL public.legacy_change_objects(c.before_data,c.after_data) o
 WHERE c.source_id IN ('entra_soa','exchange_soa') AND c.object_id=c.source_id;
CREATE INDEX change_bundles_source_idx ON collection.change_bundles(source_id,run_id,storage_id DESC);
INSERT INTO collection.change_counts
 SELECT c.run_id,c.source_id,t.change_type,sum(t.n) FROM collection.changes c
 CROSS JOIN LATERAL public.change_tallies(c.source_id,c.object_id,c.change_type,c.before_data,c.after_data) t GROUP BY c.run_id,c.source_id,t.change_type;
INSERT INTO collection.change_bundles
 SELECT id,run_id,source_id,jsonb_array_length(after_data->'Records') FROM collection.changes WHERE source_id IN ('entra_soa','exchange_soa') AND object_id=source_id;
CREATE TRIGGER collection_change_counts AFTER INSERT OR UPDATE OR DELETE ON collection.changes FOR EACH ROW EXECUTE FUNCTION public.maintain_change_counts();
ANALYZE collection.change_counts;
ANALYZE collection.change_bundles;
ANALYZE collection.change_objects;

DO $migration$ DECLARE t record; ddl text := $schema$LOCK TABLE collection.changes IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE collection.change_counts (
 run_id uuid NOT NULL,source_id text NOT NULL,change_type text NOT NULL,count bigint NOT NULL CHECK(count>=0),
 PRIMARY KEY(run_id,source_id,change_type)
);
CREATE TABLE collection.change_bundles (
 storage_id bigint PRIMARY KEY,run_id uuid NOT NULL,source_id text NOT NULL,records integer
);
CREATE TABLE collection.change_objects (
 storage_id bigint NOT NULL REFERENCES collection.changes(id) ON DELETE CASCADE,run_id uuid NOT NULL,source_id text NOT NULL,
 object_id text NOT NULL,change_type text NOT NULL,before_data jsonb,after_data jsonb,created_at timestamptz NOT NULL,
 PRIMARY KEY(storage_id,object_id)
);
CREATE INDEX change_objects_run_idx ON collection.change_objects(run_id,storage_id,object_id);
INSERT INTO collection.change_objects
 SELECT c.id,c.run_id,c.source_id,o.object_id,o.change_type,o.before_data,o.after_data,c.created_at
 FROM collection.changes c CROSS JOIN LATERAL public.legacy_change_objects(c.before_data,c.after_data) o
 WHERE c.source_id IN ('entra_soa','exchange_soa') AND c.object_id=c.source_id;
CREATE INDEX change_bundles_source_idx ON collection.change_bundles(source_id,run_id,storage_id DESC);
INSERT INTO collection.change_counts
 SELECT c.run_id,c.source_id,t.change_type,sum(t.n) FROM collection.changes c
 CROSS JOIN LATERAL public.change_tallies(c.source_id,c.object_id,c.change_type,c.before_data,c.after_data) t GROUP BY c.run_id,c.source_id,t.change_type;
INSERT INTO collection.change_bundles
 SELECT id,run_id,source_id,jsonb_array_length(after_data->'Records') FROM collection.changes WHERE source_id IN ('entra_soa','exchange_soa') AND object_id=source_id;
CREATE TRIGGER collection_change_counts AFTER INSERT OR UPDATE OR DELETE ON collection.changes FOR EACH ROW EXECUTE FUNCTION public.maintain_change_counts();
ANALYZE collection.change_counts;
ANALYZE collection.change_bundles;
ANALYZE collection.change_objects;
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_collection_changes')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\mcollection\.change_objects\M',quote_ident(t.prefix || '_collection_change_objects'),'g'),'\mchange_objects_run_idx\M',quote_ident(t.prefix || '_change_objects_run_idx'),'g'),'\mcollection\.change_counts\M',quote_ident(t.prefix || '_collection_change_counts'),'g'),'\mcollection\.change_bundles\M',quote_ident(t.prefix || '_collection_change_bundles'),'g'),'\mcollection\.changes\M',quote_ident(t.prefix || '_collection_changes'),'g'),'\mchange_bundles_source_idx\M',quote_ident(t.prefix || '_change_bundles_source_idx'),'g');
  END IF;
 END LOOP;
END $migration$;
