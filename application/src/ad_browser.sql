CREATE TABLE ad_browser_records(storage text NOT NULL,record_key text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,ordinal bigint NOT NULL,data jsonb NOT NULL,PRIMARY KEY(storage,record_key));
CREATE INDEX ad_browser_identity_idx ON ad_browser_records(storage,tenant_id,object_id);
CREATE INDEX ad_browser_name_idx ON ad_browser_records(storage,tenant_id,lower(data->>'name'),object_id);
CREATE INDEX ad_browser_dn_idx ON ad_browser_records(storage,tenant_id,lower(data->>'dn'));
CREATE INDEX ad_browser_parent_idx ON ad_browser_records(storage,tenant_id,lower(data->>'parent_dn'));
CREATE TABLE ad_membership_refs(storage text NOT NULL,record_key text NOT NULL,tenant_id text NOT NULL,member_dn text NOT NULL,relation text NOT NULL,PRIMARY KEY(storage,record_key,member_dn,relation));
CREATE INDEX ad_membership_person_idx ON ad_membership_refs(storage,tenant_id,member_dn,record_key);
CREATE TABLE ad_cloud_identities(row_id bigint PRIMARY KEY,source_id text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,sid text NOT NULL,anchor text NOT NULL,upn text NOT NULL,data jsonb NOT NULL);
CREATE INDEX ad_cloud_object_idx ON ad_cloud_identities(tenant_id,source_id,object_id);
CREATE INDEX ad_cloud_sid_idx ON ad_cloud_identities(tenant_id,source_id,sid) WHERE sid<>'';
CREATE INDEX ad_cloud_anchor_idx ON ad_cloud_identities(tenant_id,source_id,anchor) WHERE anchor<>'';
CREATE INDEX ad_cloud_upn_idx ON ad_cloud_identities(tenant_id,source_id,upn) WHERE upn<>'';
CREATE INDEX ad_query_object_idx ON ad_query_records(storage,tenant_id,collection,object_id);
INSERT INTO ad_browser_records SELECT storage,record_key,tenant_id,object_id,ordinal,public.ad_browser_profile(profile) FROM ad_query_records WHERE collection='Records';
INSERT INTO ad_membership_refs SELECT storage,record_key,tenant_id,lower(btrim(value)),'direct' FROM ad_query_records CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(profile->'members','[]')) WHERE collection='Records'
 UNION SELECT storage,record_key,tenant_id,lower(btrim(value)),'primary' FROM ad_query_records CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(profile->'primary_group_members','[]')) WHERE collection='Records' UNION SELECT storage,record_key,tenant_id,lower(btrim(value)),'member_of' FROM ad_query_records CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(profile->'member_of','[]')) WHERE collection='Records' ON CONFLICT DO NOTHING;
INSERT INTO ad_cloud_identities SELECT row_id,source_id,tenant_id,lower(id),lower(coalesce(public.ad_field(data,'OnPremisesSecurityIdentifier'),'')),coalesce(public.ad_field(data,'OnPremisesImmutableId'),''),lower(coalesce(public.ad_field(data,'UserPrincipalName'),'')),public.ad_cloud_profile(data,lower(id)) FROM source_entity_profiles
 CROSS JOIN LATERAL (SELECT coalesce(nullif(public.ad_field(data,'Id'),''),nullif(public.ad_field(data,'ResourceId'),''),public.ad_field(data,'GroupId')) id) k
 WHERE retired_at IS NULL AND ((source_id='users' AND collection='Users') OR (source_id='groups' AND collection='Resources')) AND id ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$';
CREATE TRIGGER ad_browser AFTER INSERT OR UPDATE OR DELETE ON ad_query_records FOR EACH ROW EXECUTE FUNCTION public.maintain_ad_browser();
CREATE TRIGGER ad_cloud_identity AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_ad_cloud_identity();
ANALYZE ad_browser_records; ANALYZE ad_membership_refs; ANALYZE ad_cloud_identities;
