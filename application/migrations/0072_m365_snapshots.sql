ALTER TABLE collection.runs ADD COLUMN m365_periods jsonb NOT NULL DEFAULT '["D7"]';
CREATE INDEX source_m365_snapshot_idx ON source_records(tenant_id,(data->>'Report'),ordinal DESC)
 WHERE source_id='m365' AND collection='Snapshots' AND retired_at IS NULL;
DO $$ DECLARE t record; BEGIN
 FOR t IN SELECT lower(code) prefix FROM platform_tenants LOOP
  IF to_regclass('public.' || t.prefix || '_source_records') IS NOT NULL THEN
   EXECUTE format('CREATE INDEX %I ON public.%I(tenant_id,(data->>''Report''),ordinal DESC) WHERE source_id=''m365'' AND collection=''Snapshots'' AND retired_at IS NULL',t.prefix || '_source_m365_snapshot_idx',t.prefix || '_source_records');
  END IF;
  IF to_regclass('collection.' || t.prefix || '_runs') IS NOT NULL THEN
   EXECUTE format('ALTER TABLE collection.%I ADD COLUMN m365_periods jsonb NOT NULL DEFAULT ''["D7"]''',t.prefix || '_runs');
  END IF;
 END LOOP;
END $$;

CREATE INDEX source_m365_payload_ref_idx ON source_records(tenant_id,(data->>'PayloadId'))
 WHERE source_id='m365' AND collection='Snapshots';
DO $$ DECLARE t record; BEGIN
 FOR t IN SELECT lower(code) prefix FROM platform_tenants LOOP
  IF to_regclass('public.' || t.prefix || '_source_records') IS NOT NULL THEN
   EXECUTE format('CREATE INDEX %I ON public.%I(tenant_id,(data->>''PayloadId'')) WHERE source_id=''m365'' AND collection=''Snapshots''',t.prefix || '_source_m365_payload_ref_idx',t.prefix || '_source_records');
  END IF;
 END LOOP;
END $$;
