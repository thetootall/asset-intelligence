-- Central presentation configuration, explicitly keyed by workspace. No evidence is copied.
CREATE TABLE platform_dashboard_views (
    id UUID PRIMARY KEY,
    workspace TEXT NOT NULL,
    definition JSONB NOT NULL CHECK (jsonb_typeof(definition)='object'),
    version BIGINT NOT NULL DEFAULT 1,
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX platform_dashboard_views_workspace ON platform_dashboard_views(workspace,updated_at DESC);
