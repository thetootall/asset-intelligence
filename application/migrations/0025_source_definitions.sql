-- Portal-defined staged inputs are central configuration scoped by workspace.
CREATE TABLE platform_source_definitions (
 workspace TEXT NOT NULL, source_id TEXT NOT NULL,
 definition JSONB NOT NULL, actor TEXT NOT NULL,
 created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
 PRIMARY KEY(workspace,source_id)
);
