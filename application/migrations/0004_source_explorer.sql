CREATE TABLE source_documents (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    kind TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    source_completed_at TEXT,
    imported_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    metadata JSONB NOT NULL
);
CREATE TABLE source_collections (
    source_id TEXT NOT NULL REFERENCES source_documents(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    count BIGINT NOT NULL,
    columns JSONB NOT NULL,
    PRIMARY KEY(source_id,name)
);
CREATE TABLE source_records (
    row_id BIGSERIAL PRIMARY KEY,
    source_id TEXT NOT NULL REFERENCES source_documents(id) ON DELETE CASCADE,
    collection TEXT NOT NULL,
    ordinal BIGINT NOT NULL,
    tenant_id TEXT NOT NULL DEFAULT '',
    object_id TEXT NOT NULL DEFAULT '',
    parent_id TEXT NOT NULL DEFAULT '',
    data JSONB NOT NULL
);
CREATE INDEX source_records_object_idx ON source_records(source_id,collection,tenant_id,object_id);
CREATE INDEX source_records_parent_idx ON source_records(source_id,collection,tenant_id,parent_id);
CREATE INDEX source_records_page_idx ON source_records(source_id,collection,ordinal);
