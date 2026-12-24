CREATE FUNCTION public.maintain_shadow_reference_pages() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('shadow_endpoint_refs')); BEGIN
 -- Derived report references only; source evidence is never changed here.
 EXECUTE format('INSERT INTO %I.%I AS target(evidence_key,ordinal,summary_id)
 SELECT $1,ordinality,id FROM unnest($2::text[]) WITH ORDINALITY r(id,ordinality)
 ON CONFLICT(evidence_key,ordinal) DO UPDATE SET summary_id=EXCLUDED.summary_id
 WHERE target.summary_id IS DISTINCT FROM EXCLUDED.summary_id',TG_TABLE_SCHEMA,p||'shadow_endpoint_ref_items') USING NEW.evidence_key,NEW.summary_ids;
 EXECUTE format('DELETE FROM %I.%I WHERE evidence_key=$1 AND ordinal>$2',TG_TABLE_SCHEMA,p||'shadow_endpoint_ref_items') USING NEW.evidence_key,cardinality(NEW.summary_ids);
 RETURN NULL;
END $fn$;

LOCK TABLE shadow_endpoint_refs IN SHARE ROW EXCLUSIVE MODE;
ALTER TABLE shadow_endpoint_refs ADD COLUMN summary_count integer GENERATED ALWAYS AS (cardinality(summary_ids)) STORED;
CREATE TABLE shadow_endpoint_ref_items (
 evidence_key text NOT NULL REFERENCES shadow_endpoint_refs(evidence_key) ON DELETE CASCADE,
 ordinal bigint NOT NULL,summary_id text NOT NULL,PRIMARY KEY(evidence_key,ordinal)
);
INSERT INTO shadow_endpoint_ref_items SELECT evidence_key,ordinality,id FROM shadow_endpoint_refs CROSS JOIN LATERAL unnest(summary_ids) WITH ORDINALITY r(id,ordinality);
CREATE TRIGGER shadow_reference_pages AFTER INSERT OR UPDATE OF summary_ids ON shadow_endpoint_refs
 FOR EACH ROW EXECUTE FUNCTION public.maintain_shadow_reference_pages();
ANALYZE shadow_endpoint_ref_items;

DO $migration$ DECLARE t record; ddl text := $schema$LOCK TABLE shadow_endpoint_refs IN SHARE ROW EXCLUSIVE MODE;
ALTER TABLE shadow_endpoint_refs ADD COLUMN summary_count integer GENERATED ALWAYS AS (cardinality(summary_ids)) STORED;
CREATE TABLE shadow_endpoint_ref_items (
 evidence_key text NOT NULL REFERENCES shadow_endpoint_refs(evidence_key) ON DELETE CASCADE,
 ordinal bigint NOT NULL,summary_id text NOT NULL,PRIMARY KEY(evidence_key,ordinal)
);
INSERT INTO shadow_endpoint_ref_items SELECT evidence_key,ordinality,id FROM shadow_endpoint_refs CROSS JOIN LATERAL unnest(summary_ids) WITH ORDINALITY r(id,ordinality);
CREATE TRIGGER shadow_reference_pages AFTER INSERT OR UPDATE OF summary_ids ON shadow_endpoint_refs
 FOR EACH ROW EXECUTE FUNCTION public.maintain_shadow_reference_pages();
ANALYZE shadow_endpoint_ref_items;
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(ddl,'\mshadow_endpoint_ref_items\M',quote_ident(t.prefix || '_shadow_endpoint_ref_items'),'g'),'\mshadow_endpoint_refs\M',quote_ident(t.prefix || '_shadow_endpoint_refs'),'g');
  END IF;
 END LOOP;
END $migration$;
