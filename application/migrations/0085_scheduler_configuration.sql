-- Root control plane only. Retain daily occurrence IDs and all collection evidence.
ALTER TABLE collection.nightly_settings ADD COLUMN configuration jsonb;
ALTER TABLE collection.nightly_settings ADD COLUMN version bigint NOT NULL DEFAULT 0;
ALTER TABLE collection.nightly_settings ADD COLUMN updated_at timestamptz;
ALTER TABLE collection.nightly_settings ADD COLUMN updated_by text;
-- Only the collection service observes its deployment switch. The web process
-- must display that observation rather than its own unrelated environment.
ALTER TABLE collection.nightly_settings ADD COLUMN deployment_enabled boolean;
-- NULL until the new collector checks in. Older collectors cannot honor JSON
-- edits; the Admin API must wait for the updated scheduler before accepting saves.
ALTER TABLE collection.nightly_slots DROP CONSTRAINT nightly_slots_scenario_check;
ALTER TABLE collection.nightly_slots ADD COLUMN definition jsonb;
ALTER TABLE collection.nightly_slots ADD COLUMN configuration_version bigint;
