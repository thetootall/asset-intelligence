-- Optional DSUS connector settings contain references only, never credential values.
CREATE TABLE jira_connector (
    id TEXT PRIMARY KEY CHECK(id='DSUS'),
    configuration JSONB NOT NULL,
    version BIGINT NOT NULL DEFAULT 1,
    actor TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE jira_checks (
    id UUID PRIMARY KEY,
    config_version BIGINT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('Queued','Running','Passed','Failed')),
    actor TEXT NOT NULL,
    result JSONB NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ
);
CREATE TABLE jira_config_history (
    version BIGINT PRIMARY KEY,
    configuration JSONB NOT NULL,
    actor TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE jira_run_configs (
    run_id UUID PRIMARY KEY REFERENCES collection.runs(id),
    config_version BIGINT NOT NULL,
    configuration JSONB NOT NULL,
    evidence JSONB NOT NULL DEFAULT '{}'
);
