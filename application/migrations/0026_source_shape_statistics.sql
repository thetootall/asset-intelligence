-- Source and collection are correlated; treating them as independent reduces
-- thousands of directory rows to an estimate of one and produces nested-loop
-- plans over retained login history. Statistics change no accepted evidence.
CREATE STATISTICS IF NOT EXISTS source_records_shape_stats (dependencies,mcv,ndistinct)
ON source_id,collection,tenant_id FROM source_records;
ANALYZE source_records(source_id,collection,tenant_id);
DO $$ DECLARE t record; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE format('CREATE STATISTICS IF NOT EXISTS %I (dependencies,mcv,ndistinct) ON source_id,collection,tenant_id FROM public.%I',
     t.prefix || '_source_records_shape_stats',t.prefix || '_source_records');
   EXECUTE format('ANALYZE public.%I(source_id,collection,tenant_id)',t.prefix || '_source_records');
  END IF;
 END LOOP;
END $$;
