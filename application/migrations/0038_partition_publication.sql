-- Publication receipts are separate from successful upstream-read checkpoints.
ALTER TABLE collection.batches ADD COLUMN publication_receipts jsonb NOT NULL DEFAULT '{}';
CREATE INDEX source_records_binary_partition_idx ON source_records(source_id,(data->>'PartitionId')) WHERE collection='BinaryEvidence';
DO $$ DECLARE t record; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('collection.%I',t.prefix || '_batches')) IS NOT NULL THEN
   EXECUTE format('ALTER TABLE collection.%I ADD COLUMN publication_receipts jsonb NOT NULL DEFAULT ''{}''',t.prefix || '_batches');
   EXECUTE format('CREATE INDEX %I ON public.%I(source_id,(data->>''PartitionId'')) WHERE collection=''BinaryEvidence''',t.prefix || '_source_records_binary_partition_idx',t.prefix || '_source_records');
  END IF;
 END LOOP;
END $$;
