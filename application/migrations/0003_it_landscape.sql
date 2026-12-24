CREATE TABLE it_snapshots (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    workbook_sha256 TEXT NOT NULL UNIQUE,
    metadata JSONB NOT NULL,
    imported_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE it_applications (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    service_principal_id TEXT NOT NULL,
    source JSONB NOT NULL,
    management JSONB NOT NULL,
    version BIGINT NOT NULL DEFAULT 1,
    snapshot_id TEXT NOT NULL REFERENCES it_snapshots(id),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(tenant_id, service_principal_id)
);
CREATE INDEX it_applications_snapshot_idx ON it_applications(snapshot_id);
CREATE INDEX it_snapshots_tenant_idx ON it_snapshots(tenant_id, imported_at DESC);
