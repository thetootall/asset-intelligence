-- Bound user-detail lookups to one tenant/user without scanning every retained login.
CREATE INDEX source_records_user_login_idx ON source_records
 (tenant_id,(data->>'UserId'),(data->>'CreatedDateTime') DESC,object_id)
 WHERE source_id='access' AND collection='SignInEvents';
DO $$ DECLARE t record; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE format('CREATE INDEX %I ON public.%I (tenant_id,(data->>''UserId''),(data->>''CreatedDateTime'') DESC,object_id) WHERE source_id=''access'' AND collection=''SignInEvents''',
      t.prefix || '_source_records_user_login_idx',t.prefix || '_source_records');
  END IF;
 END LOOP;
END $$;
