CREATE FUNCTION public.maintain_identity_index() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records')); profile jsonb;
BEGIN
 IF NEW.collection='Resources' AND NEW.data->>'Kind'='Day' THEN
  EXECUTE format('INSERT INTO %I.%I(row_id,source_id,tenant_id,object_id,metadata,payload_hash,retired_at) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(row_id) DO UPDATE SET metadata=EXCLUDED.metadata,payload_hash=EXCLUDED.payload_hash,retired_at=EXCLUDED.retired_at',TG_TABLE_SCHEMA,p||'source_interval_index')
   USING NEW.row_id,NEW.source_id,NEW.tenant_id,NEW.object_id,NEW.data-'Events',md5(NEW.data::text),NEW.retired_at;
 ELSIF NEW.collection='IdentityEvents' THEN
  SELECT jsonb_object_agg(key,value) INTO profile FROM jsonb_each(NEW.data) WHERE key=ANY(ARRAY['Id','SourceTable','DuplicateOrdinal','Query','QueryType','QueryTarget','AccountDisplayName','TargetAccountUpn','Timestamp','ActionType','LogonType','Protocol','ReportId','AccountDomain','AccountName','AccountSid','AccountUpn','AccountObjectId','DeviceName','DeviceType','IPAddress','Port','DestinationDeviceName','DestinationIPAddress','DestinationPort','TargetDeviceName','TargetAccountDisplayName','FailureReason','Application','Location','ISP','KerberosType','SPN','ErrorText','EncryptionType','EventCount','SourceOS','SourceOSVersion','KdcOptions','TargetDevice','TicketAuthTime','TicketStartTime','TicketEndTime','WindowStart','WindowEnd']);
  EXECUTE format('INSERT INTO %I.%I(row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,event_time,event_count,data,retired_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) ON CONFLICT(row_id) DO UPDATE SET event_time=EXCLUDED.event_time,event_count=EXCLUDED.event_count,data=EXCLUDED.data,retired_at=EXCLUDED.retired_at',TG_TABLE_SCHEMA,p||'source_identity_events')
   USING NEW.row_id,NEW.source_id,NEW.collection,NEW.tenant_id,NEW.object_id,NEW.parent_id,NEW.ordinal,(NEW.data->>'Timestamp')::timestamptz,(NEW.data->>'EventCount')::bigint,profile,NEW.retired_at;
 END IF;
 RETURN NULL;
END $fn$;
