-- Add orchestration metadata without replaying, replacing or deleting jobs.
ALTER TABLE collection.nightly_slots DROP CONSTRAINT nightly_slots_scenario_check;
ALTER TABLE collection.nightly_slots ADD CONSTRAINT nightly_slots_scenario_check
 CHECK (scenario IN ('entra','identity','apps','m365','devices','jira','binary'));
