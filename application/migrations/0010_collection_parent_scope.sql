ALTER TABLE collection.plans ADD COLUMN deferred_parent_ids JSONB NOT NULL DEFAULT '[]';
