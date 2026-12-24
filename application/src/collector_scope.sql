CREATE TABLE collector_scope_settings (
 source_id text PRIMARY KEY, version bigint NOT NULL CHECK(version>0),
 scope jsonb NOT NULL, updated_at timestamptz NOT NULL DEFAULT now(), updated_by text NOT NULL
);
ALTER TABLE collection.runs ADD COLUMN collector_scopes jsonb NOT NULL DEFAULT '{}';
ALTER TABLE collection.runs ADD COLUMN configuration jsonb NOT NULL DEFAULT '{}';
ALTER TABLE source_ingestion_runs ADD COLUMN configuration jsonb NOT NULL DEFAULT '{}';
