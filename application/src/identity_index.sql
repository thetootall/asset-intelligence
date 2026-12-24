CREATE TABLE source_identity_events (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL, collection text NOT NULL, tenant_id text NOT NULL,
 object_id text NOT NULL, parent_id text NOT NULL, ordinal bigint NOT NULL,
 event_time timestamptz NOT NULL, event_count bigint NOT NULL CHECK(event_count>0),
 data jsonb NOT NULL, retired_at timestamptz
);
CREATE INDEX identity_events_time_idx ON source_identity_events(source_id,tenant_id,event_time,row_id) WHERE retired_at IS NULL;
CREATE INDEX identity_events_destination_idx ON source_identity_events(tenant_id,lower(data->>'DestinationDeviceName'),event_time) WHERE retired_at IS NULL;
CREATE INDEX identity_events_account_idx ON source_identity_events(tenant_id,lower(data->>'AccountName'),event_time) WHERE retired_at IS NULL;
CREATE INDEX identity_events_device_idx ON source_identity_events(tenant_id,lower(data->>'DeviceName'),event_time) WHERE retired_at IS NULL;
CREATE TRIGGER source_identity_index AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('defender_identity_logons','defender_identity_queries'))
 EXECUTE FUNCTION public.maintain_identity_index();
