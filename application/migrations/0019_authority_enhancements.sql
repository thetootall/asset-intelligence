-- Only explicit requests are queued. Existing accepted evidence is untouched.
CREATE TABLE collection.enhancements (
 parent_run uuid NOT NULL REFERENCES collection.runs(id),
 source_id text NOT NULL CHECK(source_id IN ('entra_soa','exchange_soa')),
 child_run uuid UNIQUE REFERENCES collection.runs(id),
 created_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(parent_run,source_id)
);
-- Existing target workspaces receive the same additive control table.
DO $$ DECLARE t record; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('collection.%I',t.prefix || '_runs')) IS NOT NULL THEN
   EXECUTE format('CREATE TABLE %I.%I (
    parent_run uuid NOT NULL REFERENCES collection.%I(id),
    source_id text NOT NULL CHECK(source_id IN (''entra_soa'',''exchange_soa'')),
    child_run uuid UNIQUE REFERENCES collection.%I(id),
    created_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY(parent_run,source_id))',
    'collection',t.prefix || '_enhancements',t.prefix || '_runs',t.prefix || '_runs');
  END IF;
 END LOOP;
END $$;
