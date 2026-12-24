CREATE TABLE source_application_fields(
 row_id bigint PRIMARY KEY REFERENCES source_entity_profiles(row_id) ON DELETE CASCADE,
 source_id text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,data jsonb NOT NULL);
CREATE INDEX source_application_identity_idx ON source_application_fields(source_id,tenant_id,object_id);
CREATE INDEX source_application_name_idx ON source_application_fields(source_id,lower(data->>'display_name'),object_id);
CREATE INDEX source_application_key_idx ON source_application_fields(('entra:'||tenant_id||':'||object_id)) WHERE source_id='enterprise';
CREATE INDEX source_entity_entra_key_idx ON source_entity_profiles(('entra:'||tenant_id||':'||object_id)) WHERE retired_at IS NULL AND source_id='enterprise' AND collection='Resources';
INSERT INTO source_application_fields SELECT row_id,source_id,tenant_id,object_id,public.application_fields(source_id,data)
 FROM source_entity_profiles WHERE retired_at IS NULL AND
 ((source_id IN ('enterprise','provisioning') AND collection='Resources') OR (source_id='access' AND collection='Records'));
CREATE TRIGGER application_fields AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_application_fields();
CREATE TABLE asset_application_links(asset_id text NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
 tenant_id text NOT NULL,service_principal_id text NOT NULL,name text NOT NULL,mapping_status text NOT NULL,
 PRIMARY KEY(asset_id,tenant_id,service_principal_id));
CREATE INDEX asset_application_identity_idx ON asset_application_links(tenant_id,service_principal_id,asset_id);
INSERT INTO asset_application_links SELECT a.id,e.* FROM assets a CROSS JOIN LATERAL public.asset_application_edges(a.source,a.management) e;
CREATE TRIGGER asset_application_links AFTER INSERT OR UPDATE OR DELETE ON assets FOR EACH ROW EXECUTE FUNCTION public.maintain_asset_application_links();
