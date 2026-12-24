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
