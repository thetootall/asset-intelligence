-- Keep old policies unchanged; NULL direct grants means their existing permissions.
ALTER TABLE permission_policies ADD COLUMN role_grants jsonb NOT NULL DEFAULT '{}' CHECK(jsonb_typeof(role_grants)='object');
ALTER TABLE permission_policies ADD COLUMN direct_permissions jsonb CHECK(jsonb_typeof(direct_permissions)='array');
ALTER TABLE permission_changes ADD COLUMN before_grants jsonb;
ALTER TABLE permission_changes ADD COLUMN after_grants jsonb;
