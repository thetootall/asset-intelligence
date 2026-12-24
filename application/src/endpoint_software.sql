CREATE TABLE endpoint_installations(tenant_id text NOT NULL,installation_id text NOT NULL,release_id text NOT NULL,device_id text NOT NULL,inventory_id text NOT NULL,source_id text NOT NULL,priority integer NOT NULL,data jsonb NOT NULL,PRIMARY KEY(tenant_id,installation_id));
CREATE INDEX endpoint_installation_release_idx ON endpoint_installations(release_id,priority,source_id,installation_id);
CREATE INDEX endpoint_installation_device_idx ON endpoint_installations(device_id,installation_id);
CREATE INDEX endpoint_installation_inventory_idx ON endpoint_installations(tenant_id,source_id,inventory_id);
CREATE INDEX endpoint_installation_name_idx ON endpoint_installations(lower(data->>'name'),installation_id);
CREATE TABLE endpoint_release_refs(release_id text NOT NULL,category text NOT NULL,value text NOT NULL,n bigint NOT NULL CHECK(n>0),PRIMARY KEY(release_id,category,value));
CREATE TABLE endpoint_releases(release_id text PRIMARY KEY,devices bigint NOT NULL,data jsonb NOT NULL);
CREATE INDEX endpoint_release_name_idx ON endpoint_releases(lower(data->>'name'),release_id);
CREATE INDEX source_entity_installation_key_idx ON source_entity_profiles(tenant_id,(data->>'id')) WHERE collection='SoftwareInstallations' AND retired_at IS NULL;
CREATE INDEX source_legacy_installation_key_idx ON source_legacy_software((data->>'installation_id'),row_id);
CREATE TRIGGER endpoint_software_entity AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_entity();
CREATE TRIGGER endpoint_software_legacy AFTER INSERT OR UPDATE OR DELETE ON source_legacy_software FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_legacy();
CREATE TRIGGER endpoint_software_link AFTER INSERT OR UPDATE OR DELETE ON endpoint_inventory_links FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_link();
CREATE TRIGGER endpoint_software_collection AFTER INSERT OR DELETE ON source_collections FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_collection();
CREATE TRIGGER endpoint_software_device AFTER INSERT OR UPDATE ON endpoint_device_index FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_device();
-- Seed the new tables in bulk. Per-installation transaction advisory locks
-- would accumulate across the whole migration and exhaust PostgreSQL lock memory.
-- Create the rollup trigger after seeding; ordinary publication keeps its locks.
WITH candidates AS (
 SELECT r.tenant_id,r.data->>'id' installation_id,
 r.data||jsonb_build_object('id',r.data->>'release_id','installation_id',r.data->>'id','device_id',l.endpoint_id,'device_name',e.data->>'name') data
 FROM source_entity_profiles r JOIN endpoint_inventory_links l ON l.tenant_id=r.tenant_id AND l.source_id=r.source_id AND l.inventory_id=r.parent_id
 JOIN endpoint_device_index e ON e.tenant_id=l.tenant_id AND e.endpoint_id=l.endpoint_id
 WHERE r.retired_at IS NULL AND r.collection='SoftwareInstallations' AND r.data->>'id' IS NOT NULL
 UNION ALL
 SELECT l.tenant_id,s.data->>'installation_id',s.data||jsonb_build_object('device_id',l.endpoint_id,'device_name',e.data->>'name')
 FROM source_legacy_software s JOIN endpoint_inventory_links l ON l.row_id=s.row_id
 JOIN endpoint_device_index e ON e.tenant_id=l.tenant_id AND e.endpoint_id=l.endpoint_id
 WHERE s.data->>'installation_id' IS NOT NULL AND NOT EXISTS(SELECT 1 FROM source_collections c WHERE c.source_id=l.source_id AND c.name='SoftwareInstallations')
), chosen AS (
 SELECT DISTINCT ON(tenant_id,installation_id) tenant_id,installation_id,data FROM candidates ORDER BY tenant_id,installation_id,data::text
)
INSERT INTO endpoint_installations(tenant_id,installation_id,release_id,device_id,inventory_id,source_id,priority,data)
 SELECT tenant_id,installation_id,data->>'id',data->>'device_id',data->>'inventory_id',data->>'source',coalesce((data->>'source_priority')::int,2),data FROM chosen;
INSERT INTO endpoint_release_refs(release_id,category,value,n)
 SELECT release_id,'device',tenant_id||':'||device_id,count(*) FROM endpoint_installations GROUP BY release_id,tenant_id||':'||device_id
 UNION ALL SELECT release_id,'source',source_id,count(*) FROM endpoint_installations GROUP BY release_id,source_id;
WITH preferred AS (
 SELECT DISTINCT ON(release_id) release_id,data FROM endpoint_installations ORDER BY release_id,priority,source_id,installation_id
), counts AS (
 SELECT release_id,count(*) FILTER(WHERE category='device') devices,
 string_agg(value,', ' ORDER BY value) FILTER(WHERE category='source') sources FROM endpoint_release_refs GROUP BY release_id
)
INSERT INTO endpoint_releases(release_id,devices,data)
 SELECT p.release_id,c.devices,(p.data-ARRAY['installation_id','inventory_id','device_id','device_name','identity_basis'])||jsonb_build_object('devices',c.devices,'sources',c.sources)
 FROM preferred p JOIN counts c USING(release_id);
CREATE TRIGGER endpoint_software_rollup AFTER INSERT OR UPDATE OR DELETE ON endpoint_installations FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_release();
ANALYZE endpoint_installations; ANALYZE endpoint_releases;
