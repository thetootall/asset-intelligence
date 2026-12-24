-- Sort the compact catalog before fetching page payloads. Keep existing typed
-- numeric/boolean/text ordering, unknown values and stable identity tie breakers.
CREATE OR REPLACE FUNCTION public.sam_grid_sort(value text) RETURNS jsonb
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $fn$
 SELECT CASE WHEN nullif(btrim(value),'') IS NULL THEN NULL
 WHEN length(value)<=100 AND value ~ '^[+-]?([0-9]+[.]?[0-9]*|[.][0-9]+)$' THEN to_jsonb(value::numeric)
 WHEN lower(value) IN ('true','false') THEN to_jsonb(value::boolean)
 ELSE to_jsonb(lower(value)) END
$fn$;
CREATE INDEX endpoint_device_grid_idx ON endpoint_device_index(public.sam_grid_sort(data->>'name'),endpoint_id);
CREATE INDEX endpoint_release_grid_idx ON endpoint_releases(public.sam_grid_sort(data->>'name'),release_id);
CREATE INDEX collection_changes_run_page ON collection.changes(run_id,id);
DO $migration$ DECLARE t record; BEGIN
 FOR t IN SELECT lower(code)||'_' AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix||'endpoint_device_index')) IS NOT NULL THEN
   EXECUTE format('CREATE INDEX %I ON public.%I(public.sam_grid_sort(data->>''name''),endpoint_id)',t.prefix||'endpoint_device_grid_idx',t.prefix||'endpoint_device_index');
   EXECUTE format('CREATE INDEX %I ON public.%I(public.sam_grid_sort(data->>''name''),release_id)',t.prefix||'endpoint_release_grid_idx',t.prefix||'endpoint_releases');
   IF to_regclass(format('collection.%I',t.prefix||'changes')) IS NOT NULL THEN
    EXECUTE format('CREATE INDEX %I ON collection.%I(run_id,id)',t.prefix||'collection_changes_run_page',t.prefix||'changes');
   ELSIF to_regclass(format('public.%I',t.prefix||'collection_changes')) IS NOT NULL THEN
    EXECUTE format('CREATE INDEX %I ON public.%I(run_id,id)',t.prefix||'collection_changes_run_page',t.prefix||'collection_changes');
   END IF;
  END IF;
 END LOOP;
END $migration$;
