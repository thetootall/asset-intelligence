-- Workspace-scoped, reviewed links. Collected evidence stays immutable.
CREATE TABLE platform_shadow_relationships (
    workspace TEXT NOT NULL,
    app_id TEXT NOT NULL,
    app_name TEXT NOT NULL,
    version BIGINT NOT NULL CHECK (version > 0),
    mode TEXT NOT NULL CHECK (mode IN ('Reviewed','Automatic')),
    service_principal_ids JSONB NOT NULL CHECK (jsonb_typeof(service_principal_ids)='array'),
    asset_ids JSONB NOT NULL CHECK (jsonb_typeof(asset_ids)='array'),
    reason TEXT NOT NULL,
    evidence TEXT NOT NULL,
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (workspace, app_id)
);
