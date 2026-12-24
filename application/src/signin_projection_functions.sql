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
