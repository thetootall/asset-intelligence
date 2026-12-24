-- Central control-plane configuration, explicitly keyed by workspace.
CREATE TABLE platform_ingestion_setups (
    workspace TEXT NOT NULL, source_id TEXT NOT NULL, version BIGINT NOT NULL DEFAULT 1,
    mode TEXT NOT NULL CHECK(mode IN ('static','manual','scheduled')),
    schedule TEXT, suspended BOOLEAN NOT NULL DEFAULT true,
    actor TEXT NOT NULL, updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY(workspace,source_id)
);
CREATE TABLE platform_portfolio_assessments (
    id UUID PRIMARY KEY, actor TEXT NOT NULL, created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(), status TEXT NOT NULL,
    workbook JSONB NOT NULL, options JSONB NOT NULL, baseline_hash TEXT NOT NULL,
    report JSONB, report_html TEXT, artifact JSONB, artifact_hash TEXT,
    message TEXT NOT NULL DEFAULT '', published_at TIMESTAMPTZ
);
