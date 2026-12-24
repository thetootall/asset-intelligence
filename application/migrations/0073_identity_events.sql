CREATE FUNCTION public.maintain_identity_index() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records')); profile jsonb;
BEGIN
 IF NEW.collection='Resources' AND NEW.data->>'Kind'='Day' THEN
  EXECUTE format('INSERT INTO %I.%I(row_id,source_id,tenant_id,object_id,metadata,payload_hash,retired_at) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(row_id) DO UPDATE SET metadata=EXCLUDED.metadata,payload_hash=EXCLUDED.payload_hash,retired_at=EXCLUDED.retired_at',TG_TABLE_SCHEMA,p||'source_interval_index')
   USING NEW.row_id,NEW.source_id,NEW.tenant_id,NEW.object_id,NEW.data-'Events',md5(NEW.data::text),NEW.retired_at;
 ELSIF NEW.collection='IdentityEvents' THEN
  SELECT jsonb_object_agg(key,value) INTO profile FROM jsonb_each(NEW.data) WHERE key=ANY(ARRAY['Id','SourceTable','Query','QueryType','QueryTarget','AccountDisplayName','TargetAccountUpn','Timestamp','ActionType','LogonType','Protocol','ReportId','AccountDomain','AccountName','AccountSid','AccountUpn','AccountObjectId','DeviceName','DeviceType','IPAddress','Port','DestinationDeviceName','DestinationIPAddress','DestinationPort','TargetDeviceName','TargetAccountDisplayName','FailureReason','Application','Location','ISP','KerberosType','SPN','ErrorText','EncryptionType','EventCount','SourceOS','SourceOSVersion','KdcOptions','TargetDevice','TicketAuthTime','TicketStartTime','TicketEndTime','WindowStart','WindowEnd']);
  EXECUTE format('INSERT INTO %I.%I(row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,event_time,event_count,data,retired_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) ON CONFLICT(row_id) DO UPDATE SET event_time=EXCLUDED.event_time,event_count=EXCLUDED.event_count,data=EXCLUDED.data,retired_at=EXCLUDED.retired_at',TG_TABLE_SCHEMA,p||'source_identity_events')
   USING NEW.row_id,NEW.source_id,NEW.collection,NEW.tenant_id,NEW.object_id,NEW.parent_id,NEW.ordinal,(NEW.data->>'Timestamp')::timestamptz,(NEW.data->>'EventCount')::bigint,profile,NEW.retired_at;
 END IF;
 RETURN NULL;
END $fn$;

CREATE TABLE source_identity_events (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL, collection text NOT NULL, tenant_id text NOT NULL,
 object_id text NOT NULL, parent_id text NOT NULL, ordinal bigint NOT NULL,
 event_time timestamptz NOT NULL, event_count bigint NOT NULL CHECK(event_count>0),
 data jsonb NOT NULL, retired_at timestamptz
);
CREATE INDEX identity_events_time_idx ON source_identity_events(source_id,tenant_id,event_time,row_id) WHERE retired_at IS NULL;
CREATE INDEX identity_events_destination_idx ON source_identity_events(tenant_id,lower(data->>'DestinationDeviceName'),event_time) WHERE retired_at IS NULL;
CREATE INDEX identity_events_account_idx ON source_identity_events(tenant_id,lower(data->>'AccountName'),event_time) WHERE retired_at IS NULL;
CREATE INDEX identity_events_device_idx ON source_identity_events(tenant_id,lower(data->>'DeviceName'),event_time) WHERE retired_at IS NULL;
CREATE TRIGGER source_identity_index AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('defender_identity_logons','defender_identity_queries'))
 EXECUTE FUNCTION public.maintain_identity_index();

DO $migration$ DECLARE t record; ddl text:=$schema$CREATE TABLE source_identity_events (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL, collection text NOT NULL, tenant_id text NOT NULL,
 object_id text NOT NULL, parent_id text NOT NULL, ordinal bigint NOT NULL,
 event_time timestamptz NOT NULL, event_count bigint NOT NULL CHECK(event_count>0),
 data jsonb NOT NULL, retired_at timestamptz
);
CREATE INDEX identity_events_time_idx ON source_identity_events(source_id,tenant_id,event_time,row_id) WHERE retired_at IS NULL;
CREATE INDEX identity_events_destination_idx ON source_identity_events(tenant_id,lower(data->>'DestinationDeviceName'),event_time) WHERE retired_at IS NULL;
CREATE INDEX identity_events_account_idx ON source_identity_events(tenant_id,lower(data->>'AccountName'),event_time) WHERE retired_at IS NULL;
CREATE INDEX identity_events_device_idx ON source_identity_events(tenant_id,lower(data->>'DeviceName'),event_time) WHERE retired_at IS NULL;
CREATE TRIGGER source_identity_index AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('defender_identity_logons','defender_identity_queries'))
 EXECUTE FUNCTION public.maintain_identity_index();
$schema$; BEGIN
 FOR t IN SELECT lower(code) prefix FROM platform_tenants LOOP
 IF to_regclass('public.'||t.prefix||'_source_records') IS NOT NULL THEN EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\msource_identity_events\M',quote_ident(t.prefix||'_source_identity_events'),'g'),'\midentity_events_time_idx\M',quote_ident(t.prefix||'_identity_events_time_idx'),'g'),'\midentity_events_destination_idx\M',quote_ident(t.prefix||'_identity_events_destination_idx'),'g'),'\midentity_events_account_idx\M',quote_ident(t.prefix||'_identity_events_account_idx'),'g'),'\midentity_events_device_idx\M',quote_ident(t.prefix||'_identity_events_device_idx'),'g'),'\msource_records\M',quote_ident(t.prefix||'_source_records'),'g'); END IF;
 END LOOP; END $migration$;
