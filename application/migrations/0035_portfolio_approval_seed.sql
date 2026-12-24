-- Recipient edition: schema only; no original-organization records.
CREATE TABLE platform_portfolio_approval_seeds (
    workspace TEXT NOT NULL,
    svr_key TEXT NOT NULL,
    source_name TEXT NOT NULL,
    source_sha256 TEXT NOT NULL,
    prepared_date DATE NOT NULL,
    proposal JSONB NOT NULL CHECK (jsonb_typeof(proposal)='object'),
    PRIMARY KEY (workspace, svr_key)
);

