-- Narrow, transactional User Activity read index. Retained evidence stays unchanged.
LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_user_activity (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 tenant_id text NOT NULL, app_id text NOT NULL, user_id text NOT NULL,
 activity_date text, display_name text, upn text, sign_in_count bigint,
 successful_sign_in_count bigint, last_sign_in_at timestamptz, retired_at timestamptz
);
CREATE INDEX source_user_activity_window_idx ON source_user_activity(tenant_id,activity_date) WHERE retired_at IS NULL;
CREATE INDEX source_user_activity_user_idx ON source_user_activity(tenant_id,user_id,activity_date) WHERE retired_at IS NULL;
CREATE INDEX source_user_activity_app_idx ON source_user_activity(tenant_id,app_id,activity_date) WHERE retired_at IS NULL;
INSERT INTO source_user_activity
 SELECT row_id,tenant_id,parent_id,coalesce(nullif(data->>'UserId',''),object_id),data->>'Date',
 data->>'DisplayName',data->>'UserPrincipalName',(data->>'Count')::bigint,
 (data->>'SuccessfulCount')::bigint,(data->>'LastAccessedDateTime')::timestamptz,retired_at
 FROM source_records WHERE source_id='access' AND collection='UserActivity';
CREATE TRIGGER source_user_activity_projection AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id='access' AND NEW.collection='UserActivity')
 EXECUTE FUNCTION public.maintain_user_activity();
ANALYZE source_user_activity;
