-- Derived indexes only. Original observations and collection history remain retained.
CREATE TABLE source_endpoint_partitions (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL, tenant_id text NOT NULL, object_id text NOT NULL,
 kind text NOT NULL, window_start timestamptz, window_end timestamptz, active boolean NOT NULL
);
CREATE INDEX source_endpoint_partitions_scope_idx ON source_endpoint_partitions(tenant_id,source_id,kind,window_end);
CREATE TABLE source_endpoint_contributions (
 row_id bigint NOT NULL REFERENCES source_endpoint_partitions(row_id) ON DELETE CASCADE,
 identity_key text NOT NULL, identity jsonb NOT NULL, ordinal bigint NOT NULL, data jsonb NOT NULL,
 PRIMARY KEY(row_id,identity_key)
);
CREATE INDEX source_endpoint_contributions_key_idx ON source_endpoint_contributions(identity_key,row_id);
CREATE TABLE source_endpoint_summaries (
 tenant_id text NOT NULL, source_id text NOT NULL, identity_key text NOT NULL,
 identity jsonb NOT NULL, data jsonb NOT NULL, active boolean NOT NULL,
 PRIMARY KEY(tenant_id,source_id,identity_key)
);
CREATE INDEX source_endpoint_summaries_device_idx ON source_endpoint_summaries(tenant_id,source_id,(data->>'DeviceId'),identity_key) WHERE active;
CREATE INDEX source_endpoint_summaries_user_idx ON source_endpoint_summaries(tenant_id,source_id,(data->>'AccountObjectId'),identity_key) WHERE active;
CREATE INDEX source_endpoint_summaries_domain_idx ON source_endpoint_summaries(tenant_id,source_id,(data->>'Domain'),identity_key) WHERE active;
CREATE TRIGGER source_endpoint_projection AFTER INSERT OR UPDATE ON source_records
 FOR EACH ROW WHEN (NEW.collection='Resources' AND (NEW.source_id='defender_endpoint' OR (NEW.source_id='shadow_ai' AND NEW.object_id='shadow_ai')))
 EXECUTE FUNCTION public.maintain_endpoint_projection();
CREATE TRIGGER source_endpoint_projection_delete BEFORE DELETE ON source_records
 FOR EACH ROW WHEN (OLD.collection='Resources' AND (OLD.source_id='defender_endpoint' OR (OLD.source_id='shadow_ai' AND OLD.object_id='shadow_ai')))
 EXECUTE FUNCTION public.maintain_endpoint_projection();
CREATE INDEX source_device_profiles_identity_idx ON source_device_profiles(source_id,collection,tenant_id,lower(data->>'DeviceId')) WHERE retired_at IS NULL;
