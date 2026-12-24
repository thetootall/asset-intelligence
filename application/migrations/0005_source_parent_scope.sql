-- Exact relationship drill-downs should not scan all members in a source.
CREATE INDEX source_records_parent_scope_idx
    ON source_records(source_id,collection,parent_id,ordinal);
