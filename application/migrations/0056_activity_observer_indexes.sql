-- Legacy daily observations do not represent per-user sign-in totals.
CREATE FUNCTION public.observer_timestamp(value text) RETURNS timestamptz LANGUAGE plpgsql STABLE AS $fn$
BEGIN RETURN nullif(value,'')::timestamptz; EXCEPTION WHEN invalid_datetime_format OR datetime_field_overflow THEN RETURN NULL; END $fn$;
CREATE FUNCTION public.maintain_activity_observer() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_entity_profiles')); BEGIN
 IF (TG_OP='DELETE' OR NEW.source_id<>'access' OR NEW.collection<>'DailyActivity')
 AND (TG_OP='INSERT' OR OLD.source_id<>'access' OR OLD.collection<>'DailyActivity') THEN RETURN NULL; END IF;
 IF TG_OP<>'INSERT' THEN
  EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_activity_observers') USING OLD.row_id;
 END IF;
 IF TG_OP<>'DELETE' AND NEW.retired_at IS NULL AND NEW.source_id='access' AND NEW.collection='DailyActivity' THEN
  EXECUTE format('INSERT INTO %I.%I VALUES($1,$2,$3,$4,$5,$6,$7,$8)',TG_TABLE_SCHEMA,p||'source_activity_observers')
  USING NEW.row_id,NEW.tenant_id,coalesce(NEW.data->>'AppId',NEW.parent_id),lower(coalesce(NEW.data->>'LastAccessedUserId','')),
   NEW.data->>'Date',NEW.data->>'LastAccessedByDisplayName',NEW.data->>'LastAccessedByUserPrincipalName',public.observer_timestamp(NEW.data->>'LastAccessedDateTime');
 END IF;
 RETURN NULL;
END $fn$;

CREATE TABLE source_activity_observers(row_id bigint PRIMARY KEY REFERENCES source_entity_profiles(row_id) ON DELETE CASCADE,
 tenant_id text NOT NULL,app_id text NOT NULL,user_id text NOT NULL,activity_date text,display_name text,upn text,last_sign_in_at timestamptz);
CREATE INDEX source_activity_observers_user_idx ON source_activity_observers(tenant_id,user_id,activity_date);
CREATE INDEX source_activity_observers_app_idx ON source_activity_observers(tenant_id,app_id,activity_date);
INSERT INTO source_activity_observers SELECT row_id,tenant_id,coalesce(data->>'AppId',parent_id),lower(coalesce(data->>'LastAccessedUserId','')),
 data->>'Date',data->>'LastAccessedByDisplayName',data->>'LastAccessedByUserPrincipalName',public.observer_timestamp(data->>'LastAccessedDateTime')
 FROM source_entity_profiles WHERE source_id='access' AND collection='DailyActivity' AND retired_at IS NULL;
CREATE TRIGGER activity_observer AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_activity_observer();

DO $migration$ DECLARE t record; ddl text := $schema$CREATE TABLE source_activity_observers(row_id bigint PRIMARY KEY REFERENCES source_entity_profiles(row_id) ON DELETE CASCADE,
 tenant_id text NOT NULL,app_id text NOT NULL,user_id text NOT NULL,activity_date text,display_name text,upn text,last_sign_in_at timestamptz);
CREATE INDEX source_activity_observers_user_idx ON source_activity_observers(tenant_id,user_id,activity_date);
CREATE INDEX source_activity_observers_app_idx ON source_activity_observers(tenant_id,app_id,activity_date);
INSERT INTO source_activity_observers SELECT row_id,tenant_id,coalesce(data->>'AppId',parent_id),lower(coalesce(data->>'LastAccessedUserId','')),
 data->>'Date',data->>'LastAccessedByDisplayName',data->>'LastAccessedByUserPrincipalName',public.observer_timestamp(data->>'LastAccessedDateTime')
 FROM source_entity_profiles WHERE source_id='access' AND collection='DailyActivity' AND retired_at IS NULL;
CREATE TRIGGER activity_observer AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_activity_observer();
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\msource_activity_observers\M',quote_ident(t.prefix || '_source_activity_observers'),'g'),'\msource_activity_observers_user_idx\M',quote_ident(t.prefix || '_source_activity_observers_user_idx'),'g'),'\msource_activity_observers_app_idx\M',quote_ident(t.prefix || '_source_activity_observers_app_idx'),'g'),'\msource_entity_profiles\M',quote_ident(t.prefix || '_source_entity_profiles'),'g');
  END IF;
 END LOOP;
END $migration$;
