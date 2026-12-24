-- Cross-tenant integration decisions are platform control data. Target
-- evidence remains in its prefixed source tables; this table never copies it.
CREATE TABLE tenant_integration_user_mappings (
    tenant_code TEXT NOT NULL REFERENCES platform_tenants(code),
    source_user_id UUID NOT NULL,
    destination_user_id UUID,
    method TEXT NOT NULL CHECK(method IN ('AutomaticExactUpn','AutomaticMail','AutomaticDisplayName','Manual','Cleared')),
    confidence TEXT NOT NULL CHECK(confidence IN ('High','Candidate','None')),
    status TEXT NOT NULL CHECK(status IN ('Connected','Candidate','Unmatched','Cleared')),
    actor TEXT NOT NULL,
    evidence JSONB NOT NULL DEFAULT '{}',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(tenant_code, source_user_id)
);
CREATE INDEX tenant_integration_user_mappings_destination_idx ON tenant_integration_user_mappings(tenant_code,destination_user_id);
