-- Allow explicit administrator approval of Entra's normal 60-90 minute tokens.
-- Existing service settings (including the 3600-second default), grants,
-- audit history and revocation cutoffs are preserved.
ALTER TABLE mcp_service_policy
    DROP CONSTRAINT mcp_service_policy_max_token_seconds_check;
ALTER TABLE mcp_service_policy
    ADD CONSTRAINT mcp_service_policy_max_token_seconds_check
    CHECK (max_token_seconds BETWEEN 300 AND 5400);
