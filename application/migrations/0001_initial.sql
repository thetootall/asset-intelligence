CREATE TABLE snapshots (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    filename TEXT NOT NULL,
    sha256 TEXT UNIQUE NOT NULL,
    completed_at TEXT,
    status TEXT NOT NULL,
    metadata JSONB NOT NULL DEFAULT '{}',
    imported_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE assets (
    id TEXT PRIMARY KEY,
    source_key TEXT UNIQUE NOT NULL,
    source JSONB NOT NULL,
    management JSONB NOT NULL DEFAULT '{}',
    snapshot_id TEXT NOT NULL REFERENCES snapshots(id),
    version BIGINT NOT NULL DEFAULT 1,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE findings (
    id TEXT PRIMARY KEY,
    asset_id TEXT NOT NULL REFERENCES assets(id),
    rule TEXT NOT NULL,
    title TEXT NOT NULL,
    severity TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'Detected',
    assignee TEXT NOT NULL DEFAULT '',
    due_date TEXT NOT NULL DEFAULT '',
    decision TEXT NOT NULL DEFAULT '',
    evidence TEXT NOT NULL DEFAULT '',
    version BIGINT NOT NULL DEFAULT 1,
    UNIQUE(asset_id, rule)
);
CREATE TABLE audit (
    id BIGSERIAL PRIMARY KEY,
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    before_data JSONB,
    after_data JSONB,
    at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX findings_asset_idx ON findings(asset_id);
CREATE INDEX audit_entity_idx ON audit(entity_id, at DESC);
CREATE INDEX assets_snapshot_idx ON assets(snapshot_id);
