-- Only a changed event's exact identity and affected day/person group are read.
CREATE FUNCTION public.refresh_signin_identity(s text,p text,t text,k text) RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE r record; BEGIN
 EXECUTE format('SELECT row_id,parent_id,data FROM %I.%I WHERE source_id=''access'' AND collection=''SignInEvents'' AND tenant_id=$1 AND object_id=$2 AND retired_at IS NULL ORDER BY ordinal DESC,row_id DESC LIMIT 1',s,p||'source_records') INTO r USING t,k;
 IF r.row_id IS NULL THEN
  EXECUTE format('DELETE FROM %I.%I WHERE tenant_id=$1 AND event_id=$2',s,p||'source_signin_events') USING t,k;
 ELSE
  EXECUTE format('INSERT INTO %I.%I AS target(tenant_id,event_id,row_id,app_id,user_id,person_key,activity_date,occurred_at,successful,error_code,display_name,upn,application_name)
   VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) ON CONFLICT(tenant_id,event_id) DO UPDATE SET
   row_id=EXCLUDED.row_id,app_id=EXCLUDED.app_id,user_id=EXCLUDED.user_id,person_key=EXCLUDED.person_key,activity_date=EXCLUDED.activity_date,
   occurred_at=EXCLUDED.occurred_at,successful=EXCLUDED.successful,error_code=EXCLUDED.error_code,display_name=EXCLUDED.display_name,upn=EXCLUDED.upn,application_name=EXCLUDED.application_name
   WHERE (target.row_id,target.app_id,target.user_id,target.person_key,target.activity_date,target.occurred_at,target.successful,target.error_code,target.display_name,target.upn,target.application_name)
   IS DISTINCT FROM (EXCLUDED.row_id,EXCLUDED.app_id,EXCLUDED.user_id,EXCLUDED.person_key,EXCLUDED.activity_date,EXCLUDED.occurred_at,EXCLUDED.successful,EXCLUDED.error_code,EXCLUDED.display_name,EXCLUDED.upn,EXCLUDED.application_name)',s,p||'source_signin_events')
  USING t,k,r.row_id,r.parent_id,nullif(r.data->>'UserId',''),coalesce(nullif(r.data->>'UserId',''),'unattributed:'||k),coalesce(r.data->>'Date',''),r.data->>'CreatedDateTime',
   CASE r.data->>'Successful' WHEN 'true' THEN true WHEN 'false' THEN false END,r.data->'ErrorCode',coalesce(r.data->>'UserDisplayName',r.data->>'DisplayName'),r.data->>'UserPrincipalName',r.data->>'AppDisplayName';
 END IF;
END $fn$;
CREATE FUNCTION public.maintain_signin_record() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records')); BEGIN
 IF TG_OP<>'INSERT' AND OLD.source_id='access' AND OLD.collection='SignInEvents' THEN
  PERFORM public.refresh_signin_identity(TG_TABLE_SCHEMA,p,OLD.tenant_id,OLD.object_id);
 END IF;
 IF TG_OP<>'DELETE' AND NEW.source_id='access' AND NEW.collection='SignInEvents'
  AND (TG_OP='INSERT' OR (OLD.source_id,OLD.collection,OLD.tenant_id,OLD.object_id) IS DISTINCT FROM (NEW.source_id,NEW.collection,NEW.tenant_id,NEW.object_id)) THEN
  PERFORM public.refresh_signin_identity(TG_TABLE_SCHEMA,p,NEW.tenant_id,NEW.object_id);
 END IF;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.refresh_signin_day(s text,p text,t text,a text,d text,k text) RETURNS void LANGUAGE plpgsql AS $fn$
BEGIN
 -- Serialize competing source rows for this group before recomputing its counters.
 PERFORM pg_advisory_xact_lock(hashtextextended(jsonb_build_array(s,p,t,a,d,k)::text,724631911));
 EXECUTE format('INSERT INTO %I.%I(tenant_id,app_id,activity_date,person_key,user_id,event_count,successful_count,failed_count,auth_successful_count,last_seen,last_success,display_name,upn)
 SELECT $1,$2,$3,$4,min(user_id),count(*),count(*) FILTER(WHERE successful),count(*) FILTER(WHERE successful=false),count(*) FILTER(WHERE error_code #>> ''{}''=''0''),max(occurred_at),max(occurred_at) FILTER(WHERE successful),max(display_name),max(upn)
 FROM %I.%I WHERE tenant_id=$1 AND app_id=$2 AND activity_date=$3 AND person_key=$4
 ON CONFLICT(tenant_id,app_id,activity_date,person_key) DO UPDATE SET user_id=EXCLUDED.user_id,event_count=EXCLUDED.event_count,
 successful_count=EXCLUDED.successful_count,failed_count=EXCLUDED.failed_count,auth_successful_count=EXCLUDED.auth_successful_count,last_seen=EXCLUDED.last_seen,last_success=EXCLUDED.last_success,display_name=EXCLUDED.display_name,upn=EXCLUDED.upn',s,p||'source_signin_days',s,p||'source_signin_events') USING t,a,d,k;
 EXECUTE format('DELETE FROM %I.%I WHERE tenant_id=$1 AND app_id=$2 AND activity_date=$3 AND person_key=$4 AND event_count=0',s,p||'source_signin_days') USING t,a,d,k;
END $fn$;
CREATE FUNCTION public.maintain_signin_day() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_signin_events')); BEGIN
 IF TG_OP<>'INSERT' THEN
  PERFORM public.refresh_signin_day(TG_TABLE_SCHEMA,p,OLD.tenant_id,OLD.app_id,OLD.activity_date,OLD.person_key);
 END IF;
 IF TG_OP<>'DELETE' AND (TG_OP='INSERT' OR (OLD.tenant_id,OLD.app_id,OLD.activity_date,OLD.person_key) IS DISTINCT FROM (NEW.tenant_id,NEW.app_id,NEW.activity_date,NEW.person_key)) THEN
  PERFORM public.refresh_signin_day(TG_TABLE_SCHEMA,p,NEW.tenant_id,NEW.app_id,NEW.activity_date,NEW.person_key);
 END IF;
 RETURN NULL;
END $fn$;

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

DO $migration$ DECLARE t record; ddl text := $schema$-- Typed event identity lookup and compact daily counters, maintained with evidence.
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
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\msource_signin_events_window_idx\M',quote_ident(t.prefix || '_source_signin_events_window_idx'),'g'),'\msource_signin_events_person_idx\M',quote_ident(t.prefix || '_source_signin_events_person_idx'),'g'),'\msource_signin_events_day_idx\M',quote_ident(t.prefix || '_source_signin_events_day_idx'),'g'),'\msource_signin_days_window_idx\M',quote_ident(t.prefix || '_source_signin_days_window_idx'),'g'),'\msource_signin_days_user_idx\M',quote_ident(t.prefix || '_source_signin_days_user_idx'),'g'),'\msource_signin_events\M',quote_ident(t.prefix || '_source_signin_events'),'g'),'\msource_signin_days\M',quote_ident(t.prefix || '_source_signin_days'),'g'),'\msource_records\M',quote_ident(t.prefix || '_source_records'),'g');
  END IF;
 END LOOP;
END $migration$;
