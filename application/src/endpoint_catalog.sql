CREATE TABLE endpoint_device_index(row_id bigint PRIMARY KEY REFERENCES source_device_profiles(row_id) ON DELETE CASCADE,tenant_id text NOT NULL,endpoint_id text NOT NULL,directory_key text NOT NULL,data jsonb NOT NULL);
CREATE INDEX endpoint_device_identity_idx ON endpoint_device_index(tenant_id,endpoint_id);
CREATE INDEX endpoint_device_key_idx ON endpoint_device_index(tenant_id,directory_key);
CREATE INDEX endpoint_device_name_idx ON endpoint_device_index(lower(data->>'name'),endpoint_id);
CREATE TABLE endpoint_inventory_links(row_id bigint PRIMARY KEY REFERENCES source_device_profiles(row_id) ON DELETE CASCADE,tenant_id text NOT NULL,source_id text NOT NULL,inventory_id text NOT NULL,endpoint_id text NOT NULL,directory_key text NOT NULL);
CREATE INDEX endpoint_inventory_key_idx ON endpoint_inventory_links(tenant_id,directory_key);
CREATE INDEX endpoint_inventory_device_idx ON endpoint_inventory_links(tenant_id,endpoint_id);
CREATE INDEX endpoint_inventory_source_idx ON endpoint_inventory_links(source_id,tenant_id,inventory_id);
CREATE INDEX source_device_directory_key_idx ON source_device_profiles(tenant_id,public.endpoint_directory_key(source_id,data,row_id)) WHERE collection='Resources' AND retired_at IS NULL;
CREATE TRIGGER endpoint_directory_key AFTER INSERT OR UPDATE OR DELETE ON source_device_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_directory_key();
DO $backfill$ DECLARE r record; BEGIN
 FOR r IN SELECT DISTINCT tenant_id,public.endpoint_directory_key(source_id,data,row_id) k FROM source_device_profiles WHERE collection='Resources' AND source_id='entra_devices' AND retired_at IS NULL LOOP
  PERFORM public.refresh_endpoint_directory_key(current_schema(),left('source_device_profiles',length('source_device_profiles')-length('source_'||'device_profiles')),r.tenant_id,r.k);
 END LOOP;
END $backfill$;
ANALYZE endpoint_device_index; ANALYZE endpoint_inventory_links;
