-- Extend the existing per-workspace follow-up queue. Do not migrate evidence.
DO $$
DECLARE rel record; gate record;
BEGIN
  FOR rel IN SELECT c.oid,c.relname FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
    WHERE n.nspname='collection' AND c.relkind='r'
      AND (c.relname='enhancements' OR c.relname LIKE '%\_enhancements' ESCAPE '\')
  LOOP
    FOR gate IN SELECT conname FROM pg_constraint WHERE conrelid=rel.oid AND contype='c'
      AND pg_get_constraintdef(oid) LIKE '%source_id%'
    LOOP
      EXECUTE format('ALTER TABLE collection.%I DROP CONSTRAINT %I',rel.relname,gate.conname);
    END LOOP;
    EXECUTE format('ALTER TABLE collection.%I ADD CHECK (source_id IN (''entra_soa'',''exchange_soa'',''defender_endpoint''))',rel.relname);
  END LOOP;
END $$;
