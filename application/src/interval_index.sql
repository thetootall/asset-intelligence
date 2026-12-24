-- Install the seed and maintenance triggers under the same writer lock.
LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_interval_index (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,
 metadata jsonb NOT NULL,payload_hash text NOT NULL,retired_at timestamptz
);
CREATE INDEX source_interval_scope_idx ON source_interval_index(source_id,tenant_id,object_id) WHERE retired_at IS NULL;
-- Seed only interval parent records, never their millions of child observations.
INSERT INTO source_interval_index
 SELECT row_id,source_id,tenant_id,object_id,data-'Binaries'-'Peripherals'-'Endpoint',md5(data::text),retired_at
 FROM source_records WHERE source_id IN ('defender_software_evidence','defender_peripherals','defender_endpoint') AND collection='Resources' AND data->>'Kind'='Day';
CREATE TRIGGER source_interval_insert AFTER INSERT ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('defender_software_evidence','defender_peripherals','defender_endpoint') AND NEW.collection='Resources') EXECUTE FUNCTION public.maintain_source_interval();
CREATE TRIGGER source_interval_update AFTER UPDATE ON source_records FOR EACH ROW
 WHEN ((NEW.source_id IN ('defender_software_evidence','defender_peripherals','defender_endpoint') AND NEW.collection='Resources') OR (OLD.source_id IN ('defender_software_evidence','defender_peripherals','defender_endpoint') AND OLD.collection='Resources')) EXECUTE FUNCTION public.maintain_source_interval();
