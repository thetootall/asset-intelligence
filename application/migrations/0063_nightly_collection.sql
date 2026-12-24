-- Orchestration metadata only. Accepted inventory, history and cursors are unchanged.
CREATE TABLE collection.nightly_settings (
 id boolean PRIMARY KEY DEFAULT true CHECK (id),
 enabled boolean NOT NULL DEFAULT false,
 checked_at timestamptz
);
INSERT INTO collection.nightly_settings(id) VALUES(true);
CREATE TABLE collection.nightly_slots (
 day date NOT NULL,
 scenario text NOT NULL CHECK (scenario IN ('entra','apps','m365','devices','jira')),
 run_id uuid NOT NULL UNIQUE,
 not_before timestamptz NOT NULL,
 expires_at timestamptz NOT NULL,
 state text NOT NULL DEFAULT 'Waiting' CHECK (state IN ('Waiting','Queued','Skipped')),
 message text,
 retry_after timestamptz,
 PRIMARY KEY(day,scenario)
);
CREATE INDEX nightly_pending ON collection.nightly_slots(not_before) WHERE state='Waiting';
CREATE INDEX collection_active_requested ON collection.runs USING gin(requested_sources)
 WHERE status IN ('Queued','Running');
