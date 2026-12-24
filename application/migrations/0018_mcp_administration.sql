-- Central MCP control plane. No tenant evidence or collector checkpoints change.
CREATE TABLE mcp_service_policy (
    id BOOLEAN PRIMARY KEY DEFAULT true CHECK(id),
    enabled BOOLEAN NOT NULL DEFAULT false,
    allowed_clients JSONB NOT NULL DEFAULT '[]',
    max_token_seconds INTEGER NOT NULL DEFAULT 3600 CHECK(max_token_seconds BETWEEN 300 AND 3600),
    tokens_valid_after TIMESTAMPTZ NOT NULL DEFAULT 'epoch',
    version BIGINT NOT NULL DEFAULT 1,
    updated_by TEXT NOT NULL DEFAULT 'system',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
INSERT INTO mcp_service_policy(id) VALUES(true);
CREATE TABLE mcp_user_policy (
    directory_id UUID NOT NULL,
    object_id UUID NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT false,
    tokens_valid_after TIMESTAMPTZ NOT NULL DEFAULT 'epoch',
    version BIGINT NOT NULL DEFAULT 1,
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at TIMESTAMPTZ,
    last_client TEXT,
    PRIMARY KEY(directory_id,object_id)
);
CREATE TABLE mcp_policy_history (
    id BIGSERIAL PRIMARY KEY,
    subject TEXT NOT NULL,
    actor TEXT NOT NULL,
    reason TEXT NOT NULL,
    before_policy JSONB NOT NULL,
    after_policy JSONB NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
