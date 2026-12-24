-- Shared declarative queries; never source evidence or executable SQL.
CREATE TABLE platform_insights_reports (
    id UUID PRIMARY KEY,
    workspace TEXT NOT NULL,
    definition JSONB NOT NULL CHECK (jsonb_typeof(definition)='object'),
    version BIGINT NOT NULL DEFAULT 1,
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX platform_insights_reports_name ON platform_insights_reports(workspace,lower(definition->>'name'));
