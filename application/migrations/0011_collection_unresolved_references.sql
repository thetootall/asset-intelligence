ALTER TABLE collection.plans ADD COLUMN unresolved_references JSONB NOT NULL DEFAULT '[]';
