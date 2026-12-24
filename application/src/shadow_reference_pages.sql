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
