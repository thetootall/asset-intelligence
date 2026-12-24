-- Orchestration only: retain existing runs, checkpoints and accepted evidence.
ALTER TABLE collection.nightly_slots DROP CONSTRAINT nightly_slots_scenario_check;
ALTER TABLE collection.nightly_slots ADD CONSTRAINT nightly_slots_scenario_check
 CHECK (scenario IN ('entra','apps','m365','devices','jira','binary'));
