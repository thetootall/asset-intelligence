-- Existing overrides start at version 1; version 0 is insert-only.
ALTER TABLE tenant_integration_user_mappings ADD COLUMN version BIGINT NOT NULL DEFAULT 1 CHECK (version > 0);

-- Workspace-keyed governance, like Defender selections and saved reports.
-- No source evidence is copied or modified; reset decisions retain their version.
CREATE TABLE platform_shadow_svr_links (
    workspace TEXT NOT NULL,
    app_id TEXT NOT NULL,
    version BIGINT NOT NULL CHECK (version > 0),
    mode TEXT NOT NULL CHECK (mode IN ('Reviewed','Automatic')),
    svr_keys JSONB NOT NULL CHECK (jsonb_typeof(svr_keys) = 'array'),
    reason TEXT NOT NULL,
    evidence TEXT NOT NULL,
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (workspace, app_id)
);
