-- Additive control plane only. Existing DSUS domain tables and rows are untouched.
CREATE TABLE platform_tenants (
 id uuid PRIMARY KEY, code text UNIQUE NOT NULL CHECK(code ~ '^[A-Z0-9]{4,6}$' AND code <> 'DSUS'),
 name text NOT NULL, directory_id uuid NOT NULL, client_id uuid NOT NULL,
 status text NOT NULL CHECK(status IN ('Provisioning','Ready','Failed','Disabled')),
 schema_version integer NOT NULL DEFAULT 13, config_version bigint NOT NULL DEFAULT 1,
 connectivity jsonb NOT NULL DEFAULT '{}', test_id uuid, tested_at timestamptz,
 created_by text NOT NULL, created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE platform_tenant_members (
 tenant_id uuid NOT NULL REFERENCES platform_tenants(id),
 email text NOT NULL CHECK(email=lower(email)), role text NOT NULL CHECK(role IN ('viewer','editor')),
 PRIMARY KEY(tenant_id,email)
);
CREATE TABLE platform_tenant_events (
 id bigserial PRIMARY KEY, tenant_id uuid REFERENCES platform_tenants(id), actor text NOT NULL,
 action text NOT NULL, details jsonb NOT NULL DEFAULT '{}', occurred_at timestamptz NOT NULL DEFAULT now()
);
