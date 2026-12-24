ALTER TABLE collection.runs ADD COLUMN requested_sources JSONB NOT NULL DEFAULT '[]';
ALTER TABLE collection.plans ADD COLUMN contract_version INTEGER NOT NULL DEFAULT 1;
ALTER TABLE collection.plans ADD COLUMN dependencies JSONB NOT NULL DEFAULT '{}';
-- Immutable initial provenance is distinct from each accepted live generation.
ALTER TABLE source_documents ADD COLUMN seed_metadata JSONB;
UPDATE source_documents SET seed_metadata=metadata WHERE seed_metadata IS NULL;
CREATE TABLE collection.enrichment_partitions (
 run_id UUID NOT NULL REFERENCES collection.runs(id),source_id TEXT NOT NULL,
 partition_key TEXT NOT NULL,sha256 TEXT NOT NULL,
 PRIMARY KEY(run_id,source_id,partition_key)
);
CREATE TABLE collection.activity_days (
 tenant_id TEXT NOT NULL,day DATE NOT NULL,window_start TIMESTAMPTZ NOT NULL,window_end TIMESTAMPTZ NOT NULL,
 events JSONB NOT NULL,run_id UUID NOT NULL REFERENCES collection.runs(id),
 PRIMARY KEY(tenant_id,day)
);
