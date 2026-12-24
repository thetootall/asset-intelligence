-- Additive platform decisions. Collected tenant evidence remains unchanged.
CREATE TABLE tenant_integration_dispositions (
    tenant_code TEXT NOT NULL REFERENCES platform_tenants(code),
    entity_type TEXT NOT NULL CHECK(entity_type IN ('user','app')),
    object_id UUID NOT NULL,
    disposition TEXT NOT NULL CHECK(disposition IN ('Review','Migrate','NotMigrating')),
    progress TEXT NOT NULL CHECK(progress IN ('NotStarted','InProgress','Completed')),
    reason TEXT NOT NULL CHECK(length(trim(reason)) BETWEEN 1 AND 4000),
    actor TEXT NOT NULL,
    version BIGINT NOT NULL DEFAULT 1,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CHECK(disposition='Migrate' OR progress='NotStarted'),
    PRIMARY KEY(tenant_code,entity_type,object_id)
);
