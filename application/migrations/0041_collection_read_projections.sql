-- Aggregate counter changes once per statement, not once per evidence row.
-- TG_TABLE_NAME routes root and tenant tables without relying on search_path.
CREATE FUNCTION public.maintain_source_counts() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE prefix text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records')); changes text;
BEGIN
 IF TG_OP='INSERT' THEN
  changes := 'SELECT source_id,collection,1::bigint AS delta FROM new_rows WHERE retired_at IS NULL';
 ELSIF TG_OP='DELETE' THEN
  changes := 'SELECT source_id,collection,-1::bigint AS delta FROM old_rows WHERE retired_at IS NULL';
 ELSE
  changes := 'SELECT source_id,collection,1::bigint AS delta FROM new_rows WHERE retired_at IS NULL UNION ALL SELECT source_id,collection,-1::bigint AS delta FROM old_rows WHERE retired_at IS NULL';
 END IF;
 EXECUTE format('INSERT INTO %I.%I AS counts(source_id,name,count,columns)
 SELECT c.source_id,c.collection,sum(c.delta),''[]''::jsonb FROM (%s) c
 JOIN %I.%I d ON d.id=c.source_id GROUP BY c.source_id,c.collection HAVING sum(c.delta)<>0 ORDER BY c.source_id,c.collection
 ON CONFLICT(source_id,name) DO UPDATE SET count=counts.count+EXCLUDED.count',
 TG_TABLE_SCHEMA,prefix || 'source_collections',changes,TG_TABLE_SCHEMA,prefix || 'source_documents');
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.maintain_device_profile() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE prefix text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records'));
BEGIN
 EXECUTE format('INSERT INTO %I.%I(row_id,source_id,collection,tenant_id,object_id,data,retired_at,software_count)
 VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT(row_id) DO UPDATE SET source_id=EXCLUDED.source_id,collection=EXCLUDED.collection,tenant_id=EXCLUDED.tenant_id,object_id=EXCLUDED.object_id,data=EXCLUDED.data,retired_at=EXCLUDED.retired_at,software_count=EXCLUDED.software_count',
 TG_TABLE_SCHEMA,prefix || 'source_device_profiles')
 USING NEW.row_id,NEW.source_id,NEW.collection,NEW.tenant_id,NEW.object_id,NEW.data-'InstalledSoftware'-'SoftwareInventory',NEW.retired_at,jsonb_array_length(NEW.data->'InstalledSoftware');
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.resource_status_summary(payload jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT jsonb_build_object('kind',payload->'Kind','selected',payload->'Selected',
 'observations',coalesce(jsonb_array_length(coalesce(payload->'Endpoint',payload->'Peripherals')),0),
 'records',jsonb_array_length(payload->'Records'),
 'user_profiles',jsonb_array_length(payload->'Users'),'subscriptions',jsonb_array_length(payload->'Subscriptions'),
 'exchange',(SELECT count(*) FROM jsonb_array_elements(payload->'Users') u WHERE jsonb_typeof(u->'Exchange')='object'),
 'onedrive',(SELECT count(*) FROM jsonb_array_elements(payload->'Users') u WHERE jsonb_typeof(u->'OneDrive')='object'),
 'teams',(SELECT count(*) FROM jsonb_array_elements(payload->'Users') u WHERE jsonb_typeof(u->'Teams')='object'),'capabilities',payload->'Capabilities')
$fn$;
CREATE FUNCTION public.maintain_resource_summary() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE prefix text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records'));
BEGIN
 EXECUTE format('INSERT INTO %I.%I(row_id,source_id,object_id,summary,retired_at)
 VALUES($1,$2,$3,$4,$5) ON CONFLICT(row_id) DO UPDATE SET source_id=EXCLUDED.source_id,object_id=EXCLUDED.object_id,summary=EXCLUDED.summary,retired_at=EXCLUDED.retired_at',
 TG_TABLE_SCHEMA,prefix || 'source_resource_summaries')
 USING NEW.row_id,NEW.source_id,NEW.object_id,public.resource_status_summary(NEW.data),NEW.retired_at;
 RETURN NULL;
END $fn$;
-- Small transactional read projections; raw observations and revisions remain retained.
LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_device_profiles (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL, collection text NOT NULL, tenant_id text NOT NULL,
 object_id text NOT NULL, data jsonb NOT NULL, retired_at timestamptz, software_count integer
);
CREATE INDEX source_device_profiles_scope_idx ON source_device_profiles(source_id,collection,tenant_id,object_id);
INSERT INTO source_device_profiles
 SELECT row_id,source_id,collection,tenant_id,object_id,data-'InstalledSoftware'-'SoftwareInventory',retired_at,jsonb_array_length(data->'InstalledSoftware')
 FROM source_records WHERE source_id IN ('entra_devices','intune_devices','defender_devices') AND collection='Resources';
-- Completed sources already have exact counts. Reconcile only unfinished sources
-- once, before installing the counters; polling never performs this recount.
UPDATE source_collections c SET count=0 FROM source_documents d
 WHERE d.id=c.source_id AND d.metadata->>'collection_status' IS DISTINCT FROM 'Complete';
INSERT INTO source_collections(source_id,name,count,columns)
 SELECT d.id,r.collection,r.count,'[]'::jsonb FROM source_documents d
 CROSS JOIN LATERAL (SELECT collection,count(*) AS count FROM source_records
  WHERE source_id=d.id AND retired_at IS NULL GROUP BY collection OFFSET 0) r
 WHERE d.metadata->>'collection_status' IS DISTINCT FROM 'Complete'
 ON CONFLICT(source_id,name) DO UPDATE SET count=EXCLUDED.count;
CREATE TRIGGER source_counts_insert AFTER INSERT ON source_records REFERENCING NEW TABLE new_rows FOR EACH STATEMENT EXECUTE FUNCTION public.maintain_source_counts();
CREATE TRIGGER source_counts_update AFTER UPDATE ON source_records REFERENCING OLD TABLE old_rows NEW TABLE new_rows FOR EACH STATEMENT EXECUTE FUNCTION public.maintain_source_counts();
CREATE TRIGGER source_counts_delete AFTER DELETE ON source_records REFERENCING OLD TABLE old_rows FOR EACH STATEMENT EXECUTE FUNCTION public.maintain_source_counts();
CREATE TRIGGER source_device_profile AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('entra_devices','intune_devices','defender_devices') AND NEW.collection='Resources')
 EXECUTE FUNCTION public.maintain_device_profile();
CREATE TABLE source_resource_summaries (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL, object_id text NOT NULL, summary jsonb NOT NULL, retired_at timestamptz
);
CREATE INDEX source_resource_summaries_scope_idx ON source_resource_summaries(source_id,object_id);
INSERT INTO source_resource_summaries
 SELECT row_id,source_id,object_id,public.resource_status_summary(data),retired_at FROM source_records
 WHERE source_id IN ('m365','defender_cloud_apps','defender_endpoint','defender_peripherals','entra_soa','exchange_soa') AND collection='Resources';
CREATE TRIGGER source_resource_summary AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('m365','defender_cloud_apps','defender_endpoint','defender_peripherals','entra_soa','exchange_soa') AND NEW.collection='Resources')
 EXECUTE FUNCTION public.maintain_resource_summary();
ANALYZE source_device_profiles;
ANALYZE source_resource_summaries;

DO $migration$ DECLARE t record; ddl text := $schema$-- Small transactional read projections; raw observations and revisions remain retained.
LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_device_profiles (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL, collection text NOT NULL, tenant_id text NOT NULL,
 object_id text NOT NULL, data jsonb NOT NULL, retired_at timestamptz, software_count integer
);
CREATE INDEX source_device_profiles_scope_idx ON source_device_profiles(source_id,collection,tenant_id,object_id);
INSERT INTO source_device_profiles
 SELECT row_id,source_id,collection,tenant_id,object_id,data-'InstalledSoftware'-'SoftwareInventory',retired_at,jsonb_array_length(data->'InstalledSoftware')
 FROM source_records WHERE source_id IN ('entra_devices','intune_devices','defender_devices') AND collection='Resources';
-- Completed sources already have exact counts. Reconcile only unfinished sources
-- once, before installing the counters; polling never performs this recount.
UPDATE source_collections c SET count=0 FROM source_documents d
 WHERE d.id=c.source_id AND d.metadata->>'collection_status' IS DISTINCT FROM 'Complete';
INSERT INTO source_collections(source_id,name,count,columns)
 SELECT d.id,r.collection,r.count,'[]'::jsonb FROM source_documents d
 CROSS JOIN LATERAL (SELECT collection,count(*) AS count FROM source_records
  WHERE source_id=d.id AND retired_at IS NULL GROUP BY collection OFFSET 0) r
 WHERE d.metadata->>'collection_status' IS DISTINCT FROM 'Complete'
 ON CONFLICT(source_id,name) DO UPDATE SET count=EXCLUDED.count;
CREATE TRIGGER source_counts_insert AFTER INSERT ON source_records REFERENCING NEW TABLE new_rows FOR EACH STATEMENT EXECUTE FUNCTION public.maintain_source_counts();
CREATE TRIGGER source_counts_update AFTER UPDATE ON source_records REFERENCING OLD TABLE old_rows NEW TABLE new_rows FOR EACH STATEMENT EXECUTE FUNCTION public.maintain_source_counts();
CREATE TRIGGER source_counts_delete AFTER DELETE ON source_records REFERENCING OLD TABLE old_rows FOR EACH STATEMENT EXECUTE FUNCTION public.maintain_source_counts();
CREATE TRIGGER source_device_profile AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('entra_devices','intune_devices','defender_devices') AND NEW.collection='Resources')
 EXECUTE FUNCTION public.maintain_device_profile();
CREATE TABLE source_resource_summaries (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL, object_id text NOT NULL, summary jsonb NOT NULL, retired_at timestamptz
);
CREATE INDEX source_resource_summaries_scope_idx ON source_resource_summaries(source_id,object_id);
INSERT INTO source_resource_summaries
 SELECT row_id,source_id,object_id,public.resource_status_summary(data),retired_at FROM source_records
 WHERE source_id IN ('m365','defender_cloud_apps','defender_endpoint','defender_peripherals','entra_soa','exchange_soa') AND collection='Resources';
CREATE TRIGGER source_resource_summary AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('m365','defender_cloud_apps','defender_endpoint','defender_peripherals','entra_soa','exchange_soa') AND NEW.collection='Resources')
 EXECUTE FUNCTION public.maintain_resource_summary();
ANALYZE source_device_profiles;
ANALYZE source_resource_summaries;
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\msource_device_profiles_scope_idx\M',quote_ident(t.prefix || '_source_device_profiles_scope_idx'),'g'),'\msource_device_profiles\M',quote_ident(t.prefix || '_source_device_profiles'),'g'),'\msource_resource_summaries_scope_idx\M',quote_ident(t.prefix || '_source_resource_summaries_scope_idx'),'g'),'\msource_resource_summaries\M',quote_ident(t.prefix || '_source_resource_summaries'),'g'),'\msource_collections\M',quote_ident(t.prefix || '_source_collections'),'g'),'\msource_documents\M',quote_ident(t.prefix || '_source_documents'),'g'),'\msource_records\M',quote_ident(t.prefix || '_source_records'),'g');
  END IF;
 END LOOP;
END $migration$;
