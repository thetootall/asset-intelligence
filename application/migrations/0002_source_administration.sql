CREATE TABLE source_connections (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    kind TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT true,
    freshness_hours BIGINT NOT NULL CHECK (freshness_hours BETWEEN 1 AND 8760),
    version BIGINT NOT NULL DEFAULT 1,
    observation JSONB,
    last_attempt_at TIMESTAMPTZ,
    last_success_at TIMESTAMPTZ,
    last_error TEXT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE source_ingestion_runs (
    id TEXT PRIMARY KEY,
    parent_id TEXT REFERENCES source_ingestion_runs(id),
    source_id TEXT,
    source_label TEXT NOT NULL,
    actor TEXT NOT NULL,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    started_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    completed_at TIMESTAMPTZ,
    record_count BIGINT,
    source_sha256 TEXT,
    message TEXT NOT NULL DEFAULT ''
);
CREATE INDEX source_runs_started_idx ON source_ingestion_runs(started_at DESC);
