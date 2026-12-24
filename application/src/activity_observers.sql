CREATE TABLE source_activity_observers(row_id bigint PRIMARY KEY REFERENCES source_entity_profiles(row_id) ON DELETE CASCADE,
 tenant_id text NOT NULL,app_id text NOT NULL,user_id text NOT NULL,activity_date text,display_name text,upn text,last_sign_in_at timestamptz);
CREATE INDEX source_activity_observers_user_idx ON source_activity_observers(tenant_id,user_id,activity_date);
CREATE INDEX source_activity_observers_app_idx ON source_activity_observers(tenant_id,app_id,activity_date);
INSERT INTO source_activity_observers SELECT row_id,tenant_id,coalesce(data->>'AppId',parent_id),lower(coalesce(data->>'LastAccessedUserId','')),
 data->>'Date',data->>'LastAccessedByDisplayName',data->>'LastAccessedByUserPrincipalName',public.observer_timestamp(data->>'LastAccessedDateTime')
 FROM source_entity_profiles WHERE source_id='access' AND collection='DailyActivity' AND retired_at IS NULL;
CREATE TRIGGER activity_observer AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_activity_observer();
