-- Rebuildable report references, not collected evidence or historical records.
CREATE TABLE shadow_endpoint_refs (
 evidence_key text PRIMARY KEY, revision text NOT NULL, summary_ids text[] NOT NULL
);

DO $migration$ DECLARE t record; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix||'_source_records')) IS NOT NULL THEN
   EXECUTE format('CREATE TABLE %I(evidence_key text PRIMARY KEY,revision text NOT NULL,summary_ids text[] NOT NULL)',t.prefix||'_shadow_endpoint_refs');
  END IF;
 END LOOP;
END $migration$;
