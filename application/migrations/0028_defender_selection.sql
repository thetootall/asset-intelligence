-- Central collection configuration, explicitly scoped by workspace. Evidence stays
-- in the existing tenant source tables. Run selections are immutable snapshots.
CREATE TABLE platform_defender_selections (
    workspace TEXT PRIMARY KEY,
    version BIGINT NOT NULL,
    app_ids JSONB NOT NULL CHECK (jsonb_typeof(app_ids)='array'),
    categories JSONB NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(categories)='array'),
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE platform_defender_run_scopes (
    workspace TEXT NOT NULL,
    run_id UUID NOT NULL,
    selection JSONB NOT NULL CHECK (jsonb_typeof(selection)='object'),
    PRIMARY KEY(workspace,run_id)
);
