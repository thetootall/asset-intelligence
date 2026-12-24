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
