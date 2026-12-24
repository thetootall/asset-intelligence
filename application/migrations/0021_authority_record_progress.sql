-- Object progress is distinct from the atomic evidence publication bundle.
ALTER TABLE collection.plans ADD COLUMN record_progress jsonb;
DO $$ DECLARE t record; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('collection.%I',t.prefix || '_plans')) IS NOT NULL THEN
   EXECUTE format('ALTER TABLE collection.%I ADD COLUMN record_progress jsonb',t.prefix || '_plans');
  END IF;
 END LOOP;
END $$;
