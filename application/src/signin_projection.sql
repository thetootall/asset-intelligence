-- Typed event identity lookup and compact daily counters, maintained with evidence.
-- One-time backfill; HTTP readers never rebuild this from raw events.
LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_signin_events (
 tenant_id text NOT NULL, event_id text NOT NULL, row_id bigint NOT NULL,
 app_id text NOT NULL, user_id text, person_key text NOT NULL, activity_date text NOT NULL,
 occurred_at text, successful boolean, error_code jsonb, display_name text, upn text, application_name text,
 PRIMARY KEY(tenant_id,event_id)
);
CREATE INDEX source_signin_events_person_idx ON source_signin_events(tenant_id,user_id,occurred_at DESC NULLS LAST,event_id);
CREATE INDEX source_signin_events_day_idx ON source_signin_events(tenant_id,app_id,activity_date,person_key);
CREATE INDEX source_signin_events_window_idx ON source_signin_events(tenant_id,activity_date,row_id);
CREATE TABLE source_signin_days (
 tenant_id text NOT NULL, app_id text NOT NULL, activity_date text NOT NULL, person_key text NOT NULL,
 user_id text, event_count bigint NOT NULL, successful_count bigint NOT NULL, failed_count bigint NOT NULL, auth_successful_count bigint NOT NULL,
 last_seen text, last_success text, display_name text, upn text,
 PRIMARY KEY(tenant_id,app_id,activity_date,person_key)
);
CREATE INDEX source_signin_days_window_idx ON source_signin_days(tenant_id,activity_date,app_id);
CREATE INDEX source_signin_days_user_idx ON source_signin_days(tenant_id,user_id,activity_date,app_id);
INSERT INTO source_signin_events
 SELECT DISTINCT ON(tenant_id,object_id) tenant_id,object_id,row_id,parent_id,
 nullif(data->>'UserId',''),coalesce(nullif(data->>'UserId',''),'unattributed:'||object_id),
 coalesce(data->>'Date',''),data->>'CreatedDateTime',
 CASE data->>'Successful' WHEN 'true' THEN true WHEN 'false' THEN false END,
 data->'ErrorCode',coalesce(data->>'UserDisplayName',data->>'DisplayName'),data->>'UserPrincipalName',data->>'AppDisplayName'
 FROM source_records WHERE source_id='access' AND collection='SignInEvents' AND retired_at IS NULL
 ORDER BY tenant_id,object_id,ordinal DESC,row_id DESC;
INSERT INTO source_signin_days
 SELECT tenant_id,app_id,activity_date,person_key,min(user_id),count(*),count(*) FILTER(WHERE successful),
 count(*) FILTER(WHERE successful=false),count(*) FILTER(WHERE error_code #>> '{}'='0'),max(occurred_at),max(occurred_at) FILTER(WHERE successful),max(display_name),max(upn)
 FROM source_signin_events GROUP BY tenant_id,app_id,activity_date,person_key;
CREATE TRIGGER source_signin_day AFTER INSERT OR UPDATE OR DELETE ON source_signin_events
 FOR EACH ROW EXECUTE FUNCTION public.maintain_signin_day();
CREATE TRIGGER source_signin_insert AFTER INSERT ON source_records FOR EACH ROW
 WHEN (NEW.source_id='access' AND NEW.collection='SignInEvents') EXECUTE FUNCTION public.maintain_signin_record();
CREATE TRIGGER source_signin_update AFTER UPDATE ON source_records FOR EACH ROW
 WHEN ((OLD.source_id='access' AND OLD.collection='SignInEvents') OR (NEW.source_id='access' AND NEW.collection='SignInEvents')) EXECUTE FUNCTION public.maintain_signin_record();
CREATE TRIGGER source_signin_delete AFTER DELETE ON source_records FOR EACH ROW
 WHEN (OLD.source_id='access' AND OLD.collection='SignInEvents') EXECUTE FUNCTION public.maintain_signin_record();
ANALYZE source_signin_events;
ANALYZE source_signin_days;
