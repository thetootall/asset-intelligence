LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_shadow_apps (
 row_id bigint REFERENCES source_records(row_id) ON DELETE CASCADE,slot bigint,role text,source_id text NOT NULL,tenant_id text NOT NULL,
 selected boolean NOT NULL,catalog boolean NOT NULL,data jsonb NOT NULL,PRIMARY KEY(row_id,slot,role)
);
CREATE INDEX source_shadow_apps_scope_idx ON source_shadow_apps(tenant_id,source_id,catalog,selected);
CREATE INDEX source_shadow_app_id_idx ON source_shadow_apps(tenant_id,source_id,(data->>'id')) WHERE catalog;
CREATE TABLE source_shadow_people (
 row_id bigint,slot bigint,role text,identifier text NOT NULL,PRIMARY KEY(row_id,slot,role,identifier),
 FOREIGN KEY(row_id,slot,role) REFERENCES source_shadow_apps(row_id,slot,role) ON DELETE CASCADE
);
CREATE INDEX source_shadow_people_identity_idx ON source_shadow_people(lower(identifier),row_id,slot,role);
INSERT INTO source_shadow_apps SELECT r.row_id,a.slot,a.role,r.source_id,r.tenant_id,a.selected,a.catalog,a.app-'Users'
 FROM source_records r CROSS JOIN LATERAL public.shadow_app_rows(r.source_id,r.data) a WHERE r.source_id IN ('defender_cloud_apps','shadow_ai') AND r.collection='Resources';
INSERT INTO source_shadow_people SELECT DISTINCT r.row_id,a.slot,a.role,btrim(u->>'userIdentifier')
 FROM source_records r CROSS JOIN LATERAL public.shadow_app_rows(r.source_id,r.data) a CROSS JOIN LATERAL jsonb_array_elements(coalesce(a.app->'Users','[]')) u
 WHERE r.source_id IN ('defender_cloud_apps','shadow_ai') AND r.collection='Resources' AND nullif(btrim(u->>'userIdentifier'),'') IS NOT NULL;
CREATE TRIGGER source_shadow_catalog AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('defender_cloud_apps','shadow_ai') AND NEW.collection='Resources') EXECUTE FUNCTION public.maintain_shadow_catalog();
CREATE INDEX source_endpoint_actor_idx ON source_endpoint_summaries(tenant_id,source_id,lower(data->>'AccountObjectId')) WHERE active;
CREATE INDEX source_endpoint_upn_idx ON source_endpoint_summaries(tenant_id,source_id,lower(data->>'AccountUpn')) WHERE active;
CREATE INDEX source_endpoint_directory_device_idx ON source_endpoint_summaries(tenant_id,source_id,lower(data->>'AadDeviceId')) WHERE active;
ANALYZE source_shadow_apps;
ANALYZE source_shadow_people;
