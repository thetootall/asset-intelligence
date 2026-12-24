CREATE FUNCTION public.maintain_user_activity() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records'));
BEGIN
 EXECUTE format('INSERT INTO %I.%I(row_id,tenant_id,app_id,user_id,activity_date,display_name,upn,sign_in_count,successful_sign_in_count,last_sign_in_at,retired_at)
 VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) ON CONFLICT(row_id) DO UPDATE SET
 tenant_id=EXCLUDED.tenant_id,app_id=EXCLUDED.app_id,user_id=EXCLUDED.user_id,activity_date=EXCLUDED.activity_date,
 display_name=EXCLUDED.display_name,upn=EXCLUDED.upn,sign_in_count=EXCLUDED.sign_in_count,
 successful_sign_in_count=EXCLUDED.successful_sign_in_count,last_sign_in_at=EXCLUDED.last_sign_in_at,retired_at=EXCLUDED.retired_at',TG_TABLE_SCHEMA,p||'source_user_activity')
 USING NEW.row_id,NEW.tenant_id,NEW.parent_id,coalesce(nullif(NEW.data->>'UserId',''),NEW.object_id),NEW.data->>'Date',
 NEW.data->>'DisplayName',NEW.data->>'UserPrincipalName',(NEW.data->>'Count')::bigint,
 (NEW.data->>'SuccessfulCount')::bigint,(NEW.data->>'LastAccessedDateTime')::timestamptz,NEW.retired_at;
 RETURN NULL;
END $fn$;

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

DO $migration$ DECLARE t record; ddl text := $schema$-- Narrow, transactional User Activity read index. Retained evidence stays unchanged.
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
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\msource_user_activity_window_idx\M',quote_ident(t.prefix || '_source_user_activity_window_idx'),'g'),'\msource_user_activity_user_idx\M',quote_ident(t.prefix || '_source_user_activity_user_idx'),'g'),'\msource_user_activity_app_idx\M',quote_ident(t.prefix || '_source_user_activity_app_idx'),'g'),'\msource_user_activity\M',quote_ident(t.prefix || '_source_user_activity'),'g'),'\msource_records\M',quote_ident(t.prefix || '_source_records'),'g');
  END IF;
 END LOOP;
END $migration$;
