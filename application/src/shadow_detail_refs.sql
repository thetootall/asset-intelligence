-- Rebuildable report references, not collected evidence or historical records.
CREATE TABLE shadow_endpoint_refs (
 evidence_key text PRIMARY KEY, revision text NOT NULL, summary_ids text[] NOT NULL
);
