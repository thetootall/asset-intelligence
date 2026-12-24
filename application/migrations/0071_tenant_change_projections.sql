-- Existing tenants store collector tables in collection.<tenant>_*, not
-- public.<tenant>_collection_*. Migration 0050 skipped their change projections.
-- Add the missing indexes once under the source-table lock; retain all history.
DO $migration$
DECLARE t record; prefix text; ddl text := $schema$LOCK TABLE collection.changes IN SHARE ROW EXCLUSIVE MODE;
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
$schema$;
BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  prefix:=t.prefix;
  IF to_regclass(format('collection.%I',prefix||'_changes')) IS NOT NULL
     AND to_regclass(format('collection.%I',prefix||'_change_counts')) IS NULL THEN
   EXECUTE replace(replace(replace(replace(replace(replace(ddl,
    'collection.change_objects',format('collection.%I',prefix||'_change_objects')),
    'collection.change_counts',format('collection.%I',prefix||'_change_counts')),
    'collection.change_bundles',format('collection.%I',prefix||'_change_bundles')),
    'collection.changes',format('collection.%I',prefix||'_changes')),
    'change_objects_run_idx',quote_ident(prefix||'_change_objects_run_idx')),
    'change_bundles_source_idx',quote_ident(prefix||'_change_bundles_source_idx'));
  END IF;
 END LOOP;
END $migration$;
