DROP INDEX IF EXISTS collection.collection_one_active;
ALTER TABLE collection.runs ADD COLUMN job_group text NOT NULL DEFAULT 'Custom';
ALTER TABLE collection.runs ADD COLUMN waiting_for jsonb;
ALTER TABLE collection.runs ADD COLUMN reused_sources jsonb NOT NULL DEFAULT '{}';
CREATE TABLE collection.source_claims(source_id text PRIMARY KEY,run_id uuid NOT NULL REFERENCES collection.runs(id));
CREATE TABLE collection.input_snapshots(run_id uuid NOT NULL REFERENCES collection.runs(id),source_id text NOT NULL,tenant_id text NOT NULL,inputs jsonb NOT NULL,PRIMARY KEY(run_id,source_id));
DO $$ DECLARE t record; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('collection.%I',t.prefix || '_runs')) IS NOT NULL THEN
   EXECUTE format('DROP INDEX IF EXISTS collection.%I',t.prefix || '_collection_one_active');
   EXECUTE format('ALTER TABLE collection.%I ADD COLUMN job_group text NOT NULL DEFAULT ''Custom''',t.prefix || '_runs');
   EXECUTE format('ALTER TABLE collection.%I ADD COLUMN waiting_for jsonb',t.prefix || '_runs');
   EXECUTE format('ALTER TABLE collection.%I ADD COLUMN reused_sources jsonb NOT NULL DEFAULT ''{}''',t.prefix || '_runs');
   EXECUTE format('CREATE TABLE %I.%I(source_id text PRIMARY KEY,run_id uuid NOT NULL REFERENCES collection.%I(id))','collection',t.prefix || '_source_claims',t.prefix || '_runs');
   EXECUTE format('CREATE TABLE %I.%I(run_id uuid NOT NULL REFERENCES collection.%I(id),source_id text NOT NULL,tenant_id text NOT NULL,inputs jsonb NOT NULL,PRIMARY KEY(run_id,source_id))','collection',t.prefix || '_input_snapshots',t.prefix || '_runs');
  END IF;
 END LOOP;
END $$;
