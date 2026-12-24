-- Assignment is independent of reconciliation evidence and review decisions.
ALTER TABLE platform_portfolio_approval_seeds
    ADD COLUMN assignee_id TEXT,
    ADD COLUMN assignee_upn TEXT,
    ADD COLUMN assignment_version BIGINT NOT NULL DEFAULT 0 CHECK (assignment_version >= 0),
    ADD COLUMN assigned_by TEXT,
    ADD COLUMN assigned_at TIMESTAMPTZ,
    ADD CONSTRAINT portfolio_approval_assignee_pair CHECK ((assignee_id IS NULL) = (assignee_upn IS NULL));
CREATE INDEX portfolio_approval_assignee ON platform_portfolio_approval_seeds(workspace, lower(assignee_upn));
