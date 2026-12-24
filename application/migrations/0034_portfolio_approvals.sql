-- Reviewed SVR alignment, independent of collector facts and other asset mappings.
CREATE TABLE platform_portfolio_approvals (
    workspace TEXT NOT NULL,
    svr_key TEXT NOT NULL,
    version BIGINT NOT NULL CHECK (version > 0),
    status TEXT NOT NULL CHECK (status IN ('Approved','Deferred','Not applicable')),
    asset_id TEXT,
    service_principal_ids JSONB NOT NULL CHECK (jsonb_typeof(service_principal_ids)='array'),
    entra_not_applicable BOOLEAN NOT NULL DEFAULT FALSE,
    reason TEXT NOT NULL,
    evidence TEXT NOT NULL,
    evidence_version TEXT NOT NULL,
    reviewed_evidence JSONB NOT NULL,
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (workspace, svr_key)
);
