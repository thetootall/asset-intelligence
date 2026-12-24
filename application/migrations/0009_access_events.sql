CREATE TABLE access_events (
    id BIGSERIAL PRIMARY KEY,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    request_id UUID NOT NULL,
    actor TEXT,
    role TEXT,
    method TEXT NOT NULL,
    route TEXT NOT NULL,
    title TEXT NOT NULL,
    permission TEXT NOT NULL,
    status INTEGER NOT NULL,
    result TEXT NOT NULL,
    duration_ms BIGINT NOT NULL
);
CREATE INDEX access_events_recent ON access_events(id DESC);
CREATE INDEX access_events_actor ON access_events(lower(actor), id DESC);
