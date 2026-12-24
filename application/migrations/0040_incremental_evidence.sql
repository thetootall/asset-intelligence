-- Additive schema: existing evidence rows are neither renamed nor rewritten.
ALTER TABLE collection.plans ADD COLUMN observed_removals jsonb NOT NULL DEFAULT '[]';
ALTER TABLE collection.batches ADD COLUMN publication_metadata jsonb NOT NULL DEFAULT '{}';
ALTER TABLE source_records ADD COLUMN retired_at timestamptz;
ALTER TABLE source_records ADD COLUMN retirement_reason text;
CREATE VIEW source_current_records AS SELECT row_id,source_id,collection,ordinal,tenant_id,object_id,parent_id,data FROM source_records WHERE retired_at IS NULL;
CREATE TABLE collection.record_versions(version_id bigserial PRIMARY KEY,row_id bigint NOT NULL,run_id uuid NOT NULL,source_id text NOT NULL,collection text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,parent_id text NOT NULL,data jsonb NOT NULL,reason text NOT NULL,recorded_at timestamptz NOT NULL DEFAULT clock_timestamp());
CREATE INDEX record_versions_identity_idx ON collection.record_versions(source_id,collection,tenant_id,object_id,version_id);
CREATE TABLE collection.coverage(source_id text NOT NULL,scope text NOT NULL,window_start timestamptz NOT NULL,window_end timestamptz NOT NULL,run_id uuid NOT NULL,metadata jsonb NOT NULL DEFAULT '{}',PRIMARY KEY(source_id,scope,window_start,window_end),CHECK(window_end>=window_start));
DO $migration$ DECLARE t record; ddl text := $schema$ALTER TABLE collection.plans ADD COLUMN observed_removals jsonb NOT NULL DEFAULT '[]';
ALTER TABLE collection.batches ADD COLUMN publication_metadata jsonb NOT NULL DEFAULT '{}';
ALTER TABLE source_records ADD COLUMN retired_at timestamptz;
ALTER TABLE source_records ADD COLUMN retirement_reason text;
CREATE VIEW source_current_records AS SELECT row_id,source_id,collection,ordinal,tenant_id,object_id,parent_id,data FROM source_records WHERE retired_at IS NULL;
CREATE TABLE collection.record_versions(version_id bigserial PRIMARY KEY,row_id bigint NOT NULL,run_id uuid NOT NULL,source_id text NOT NULL,collection text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,parent_id text NOT NULL,data jsonb NOT NULL,reason text NOT NULL,recorded_at timestamptz NOT NULL DEFAULT clock_timestamp());
CREATE INDEX record_versions_identity_idx ON collection.record_versions(source_id,collection,tenant_id,object_id,version_id);
CREATE TABLE collection.coverage(source_id text NOT NULL,scope text NOT NULL,window_start timestamptz NOT NULL,window_end timestamptz NOT NULL,run_id uuid NOT NULL,metadata jsonb NOT NULL DEFAULT '{}',PRIMARY KEY(source_id,scope,window_start,window_end),CHECK(window_end>=window_start));$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE replace(replace(replace(replace(replace(replace(replace(ddl,'source_current_records',quote_ident(t.prefix || '_source_current_records')),'source_records',quote_ident(t.prefix || '_source_records')),'collection.record_versions','collection.' || quote_ident(t.prefix || '_record_versions')),'collection.coverage','collection.' || quote_ident(t.prefix || '_coverage')),'collection.batches','collection.' || quote_ident(t.prefix || '_batches')),'collection.plans','collection.' || quote_ident(t.prefix || '_plans')),'record_versions_identity_idx',quote_ident(t.prefix || '_record_versions_identity_idx'));
  END IF;
 END LOOP;
END $migration$;
