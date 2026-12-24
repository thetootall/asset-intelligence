-- Accepted interval hashes and planning metadata travel with the source write.
-- Reuse checks read this compact index, without fetching/decompressing children.
CREATE FUNCTION public.maintain_source_interval() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records'));
BEGIN
 IF NEW.collection='Resources' AND NEW.source_id IN ('defender_software_evidence','defender_peripherals','defender_endpoint') AND NEW.data->>'Kind'='Day' THEN
  EXECUTE format('INSERT INTO %I.%I(row_id,source_id,tenant_id,object_id,metadata,payload_hash,retired_at) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(row_id) DO UPDATE SET source_id=EXCLUDED.source_id,tenant_id=EXCLUDED.tenant_id,object_id=EXCLUDED.object_id,metadata=EXCLUDED.metadata,payload_hash=EXCLUDED.payload_hash,retired_at=EXCLUDED.retired_at',TG_TABLE_SCHEMA,p||'source_interval_index')
   USING NEW.row_id,NEW.source_id,NEW.tenant_id,NEW.object_id,NEW.data-'Binaries'-'Peripherals'-'Endpoint',md5(NEW.data::text),NEW.retired_at;
 ELSE
  EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_interval_index') USING NEW.row_id;
 END IF;
 RETURN NULL;
END $fn$;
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

DO $migration$ DECLARE t record; ddl text:=$schema$-- Install the seed and maintenance triggers under the same writer lock.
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
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix||'_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(ddl,'\msource_interval_index\M',quote_ident(t.prefix||'_source_interval_index'),'g'),'\msource_interval_scope_idx\M',quote_ident(t.prefix||'_source_interval_scope_idx'),'g'),'\msource_records\M',quote_ident(t.prefix||'_source_records'),'g');
  END IF;
 END LOOP;
END $migration$;
