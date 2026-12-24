-- Control and change history are separate from accepted source evidence.
-- Schema ownership/grants are provisioned by the database owner before rollout.
-- An existing schema needs no database-wide CREATE privilege from the app.
CREATE TABLE collection.runs (
 id UUID PRIMARY KEY, actor TEXT NOT NULL, sources JSONB NOT NULL,
 status TEXT NOT NULL DEFAULT 'Queued', stage TEXT NOT NULL DEFAULT 'Queued',
 source_id TEXT, processed BIGINT NOT NULL DEFAULT 0, total BIGINT NOT NULL DEFAULT 0,
 message TEXT NOT NULL DEFAULT '', created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
 updated_at TIMESTAMPTZ NOT NULL DEFAULT now(), completed_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX collection_one_active ON collection.runs ((true)) WHERE status IN ('Queued','Running');
CREATE TABLE collection.events (
 id BIGSERIAL PRIMARY KEY, run_id UUID NOT NULL REFERENCES collection.runs(id),
 source_id TEXT, stage TEXT NOT NULL, message TEXT NOT NULL,
 created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE collection.checkpoints (
 source_id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, version INTEGER NOT NULL,
 cursor TEXT, run_id UUID NOT NULL REFERENCES collection.runs(id), committed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE collection.batches (
 run_id UUID NOT NULL REFERENCES collection.runs(id), source_id TEXT NOT NULL,
 sha256 TEXT NOT NULL, cursor TEXT, status TEXT NOT NULL DEFAULT 'Staged',
 PRIMARY KEY(run_id,source_id)
);
CREATE TABLE collection.plans (
 run_id UUID NOT NULL REFERENCES collection.runs(id), source_id TEXT NOT NULL,
 base_imported_at TIMESTAMPTZ NOT NULL, inventory JSONB NOT NULL,
 changed_ids JSONB NOT NULL, cursor TEXT,
 PRIMARY KEY(run_id,source_id)
);
CREATE TABLE collection.partitions (
 run_id UUID NOT NULL REFERENCES collection.runs(id), source_id TEXT NOT NULL,
 object_id TEXT NOT NULL, sha256 TEXT NOT NULL,
 PRIMARY KEY(run_id,source_id,object_id)
);
CREATE TABLE collection.changes (
 id BIGSERIAL PRIMARY KEY, run_id UUID NOT NULL REFERENCES collection.runs(id),
 source_id TEXT NOT NULL, object_id TEXT NOT NULL, change_type TEXT NOT NULL,
 before_data JSONB, after_data JSONB, created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX collection_changes_page ON collection.changes(run_id,source_id,id);
