-- Hardware identity excludes observation dates, but never hashes, versions or paths.
CREATE FUNCTION public.legacy_software_rows(source text,object_id text,body jsonb) RETURNS TABLE(slot bigint,data jsonb) LANGUAGE sql IMMUTABLE AS $fn$
 SELECT ordinality,jsonb_build_object('id',md5(jsonb_build_array(source,s->>'id',s->>'version')::text),'release_id',md5(jsonb_build_array(source,s->>'id',s->>'version')::text),
 'installation_id',md5(jsonb_build_array(source,object_id,s->>'id',s->>'version')::text),'name',coalesce(s->>'displayName',s->>'name'),
 'publisher',coalesce(s->>'publisher',s->>'vendor'),'version',s->>'version','platform',s->>'platform','source',source,'source_priority',CASE WHEN source='defender_devices' THEN 1 ELSE 2 END,
 'inventory_id',object_id,'collected_at',body->>'SoftwareCollectedAt','identity_basis','Legacy product association; recollect for detailed evidence')
 FROM jsonb_array_elements(coalesce(body->'InstalledSoftware','[]')) WITH ORDINALITY a(s,ordinality)
$fn$;
CREATE FUNCTION public.device_people(body jsonb) RETURNS TABLE(user_id text,role text) LANGUAGE sql IMMUTABLE AS $fn$
 SELECT DISTINCT lower(u->>'id'),role FROM (SELECT 'user' role,u FROM jsonb_array_elements(coalesce(body->'RegisteredUsers','[]')) u
 UNION ALL SELECT 'owner',u FROM jsonb_array_elements(coalesce(body->'RegisteredOwners','[]')) u) p
 WHERE u->>'@odata.type'='#microsoft.graph.user' AND nullif(u->>'id','') IS NOT NULL
$fn$;
CREATE FUNCTION public.maintain_device_links() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records')); BEGIN
 IF NEW.source_id IN ('intune_devices','defender_devices') AND NEW.collection='Resources' THEN
  EXECUTE format('INSERT INTO %I.%I AS target(row_id,slot,data) SELECT $1,slot,data FROM public.legacy_software_rows($2,$3,$4)
   ON CONFLICT(row_id,slot) DO UPDATE SET data=EXCLUDED.data WHERE target.data IS DISTINCT FROM EXCLUDED.data',TG_TABLE_SCHEMA,p||'source_legacy_software') USING NEW.row_id,NEW.source_id,NEW.object_id,NEW.data;
  EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1 AND slot>jsonb_array_length(coalesce($2->''InstalledSoftware'',''[]''))',TG_TABLE_SCHEMA,p||'source_legacy_software') USING NEW.row_id,NEW.data;
 ELSE
  EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_legacy_software') USING NEW.row_id;
 END IF;
 IF NEW.source_id='entra_devices' AND NEW.collection='Resources' THEN
  EXECUTE format('INSERT INTO %I.%I AS target(row_id,tenant_id,device_id,user_id,role) SELECT $1,$2,$3,user_id,role FROM public.device_people($4)
   ON CONFLICT(row_id,user_id,role) DO UPDATE SET tenant_id=EXCLUDED.tenant_id,device_id=EXCLUDED.device_id WHERE (target.tenant_id,target.device_id) IS DISTINCT FROM (EXCLUDED.tenant_id,EXCLUDED.device_id)',TG_TABLE_SCHEMA,p||'source_device_people') USING NEW.row_id,NEW.tenant_id,NEW.object_id,NEW.data;
  EXECUTE format('DELETE FROM %I.%I p WHERE row_id=$1 AND NOT EXISTS(SELECT 1 FROM public.device_people($2) n WHERE n.user_id=p.user_id AND n.role=p.role)',TG_TABLE_SCHEMA,p||'source_device_people') USING NEW.row_id,NEW.data;
 ELSE
  EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_device_people') USING NEW.row_id;
 END IF;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.hardware_identity(source text,object_id text,body jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT CASE WHEN source='defender_peripherals' THEN jsonb_build_object(
 'DeviceId',body->'DeviceId','PeripheralId',coalesce(nullif(body->>'PeripheralId',''),object_id),
 'Model',body->'Model','SerialNumber',body->'SerialNumber','Class',body->'Class','Description',body->'Description')
 WHEN source='defender_software_evidence' THEN jsonb_build_object(
 'DeviceId',body->'DeviceId','FileName',body->'FileName','FolderPath',body->'FolderPath',
 'SHA1',body->'SHA1','SHA256',body->'SHA256','ProcessVersionInfoCompanyName',body->'ProcessVersionInfoCompanyName',
 'ProcessVersionInfoProductVersion',body->'ProcessVersionInfoProductVersion',
 'ProcessVersionInfoFileVersion',body->'ProcessVersionInfoFileVersion') END
$fn$;
CREATE FUNCTION public.hardware_key(tenant text,source text,object_id text,body jsonb) RETURNS uuid LANGUAGE sql IMMUTABLE AS $fn$
 SELECT md5(jsonb_build_array(tenant,source,public.hardware_identity(source,object_id,body))::text)::uuid
$fn$;
CREATE FUNCTION public.refresh_hardware_summary(sch text,p text,k uuid) RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE n bigint; first_at timestamptz; last_at timestamptz; sample bigint; BEGIN
 PERFORM pg_advisory_xact_lock(hashtextextended(sch||p||k::text,947));
 EXECUTE format('SELECT count(*),min(first_seen),max(last_seen),min(row_id) FROM %I.%I WHERE summary_id=$1 AND active',sch,p||'source_hardware_contributions') INTO n,first_at,last_at,sample USING k;
 IF n=0 THEN
  EXECUTE format('DELETE FROM %I.%I WHERE id=$1',sch,p||'source_hardware_summaries') USING k;
 ELSE
  EXECUTE format('UPDATE %I.%I SET observations=$2,sample_row_id=$5,data=(data-''FirstSeen''-''LastSeen'')||jsonb_build_object(''FirstSeen'',$3::timestamptz,''LastSeen'',$4::timestamptz) WHERE id=$1',sch,p||'source_hardware_summaries') USING k,n,first_at,last_at,sample;
 END IF;
END $fn$;
CREATE FUNCTION public.maintain_hardware_group() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_hardware_contributions')); BEGIN
 IF TG_OP='DELETE' THEN PERFORM public.refresh_hardware_summary(TG_TABLE_SCHEMA,p,OLD.summary_id);
 ELSE
  IF TG_OP='UPDATE' AND OLD.summary_id<>NEW.summary_id THEN PERFORM public.refresh_hardware_summary(TG_TABLE_SCHEMA,p,OLD.summary_id); END IF;
  PERFORM public.refresh_hardware_summary(TG_TABLE_SCHEMA,p,NEW.summary_id);
 END IF;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.maintain_hardware_record() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text := left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records')); k uuid; body jsonb; previous uuid; BEGIN
 IF (NEW.source_id='defender_peripherals' AND NEW.collection='Peripherals') OR (NEW.source_id='defender_software_evidence' AND NEW.collection='BinaryEvidence') THEN
  body:=public.hardware_identity(NEW.source_id,NEW.object_id,NEW.data);
 END IF;
 IF body IS NULL THEN
  EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_hardware_contributions') USING NEW.row_id;
  RETURN NULL;
 END IF;
 k:=public.hardware_key(NEW.tenant_id,NEW.source_id,NEW.object_id,NEW.data);
 EXECUTE format('SELECT summary_id FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_hardware_contributions') INTO previous USING NEW.row_id;
 -- Lock both affected identities in a consistent order before publishing metadata.
 PERFORM pg_advisory_xact_lock(hashtextextended(TG_TABLE_SCHEMA||p||x::text,947)) FROM (SELECT DISTINCT v x FROM unnest(ARRAY[previous,k]) v WHERE v IS NOT NULL ORDER BY v) keys;
 IF NEW.retired_at IS NULL THEN
  EXECUTE format('INSERT INTO %I.%I(id,source_id,collection,tenant_id,inventory_id,data,observations,sample_row_id) VALUES($1,$2,$3,$4,$5,$6,0,$7) ON CONFLICT(id) DO NOTHING',TG_TABLE_SCHEMA,p||'source_hardware_summaries')
   USING k,NEW.source_id,NEW.collection,NEW.tenant_id,coalesce(body->>'DeviceId',NEW.parent_id),body,NEW.row_id;
 END IF;
 EXECUTE format('INSERT INTO %I.%I AS target(row_id,summary_id,first_seen,last_seen,active) VALUES($1,$2,$3,$4,$5)
 ON CONFLICT(row_id) DO UPDATE SET summary_id=EXCLUDED.summary_id,first_seen=EXCLUDED.first_seen,last_seen=EXCLUDED.last_seen,active=EXCLUDED.active
 WHERE (target.summary_id,target.first_seen,target.last_seen,target.active) IS DISTINCT FROM (EXCLUDED.summary_id,EXCLUDED.first_seen,EXCLUDED.last_seen,EXCLUDED.active)',TG_TABLE_SCHEMA,p||'source_hardware_contributions')
 USING NEW.row_id,k,nullif(NEW.data->>'FirstSeen','')::timestamptz,nullif(NEW.data->>'LastSeen','')::timestamptz,NEW.retired_at IS NULL;
 RETURN NULL;
END $fn$;

LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_legacy_software (
 row_id bigint REFERENCES source_records(row_id) ON DELETE CASCADE,slot bigint,data jsonb NOT NULL,PRIMARY KEY(row_id,slot)
);
CREATE TABLE source_device_people (
 row_id bigint REFERENCES source_records(row_id) ON DELETE CASCADE,tenant_id text NOT NULL,device_id text NOT NULL,user_id text NOT NULL,role text NOT NULL,
 PRIMARY KEY(row_id,user_id,role)
);
CREATE INDEX source_device_people_user_idx ON source_device_people(tenant_id,user_id,device_id);
INSERT INTO source_legacy_software SELECT r.row_id,s.slot,s.data FROM source_records r CROSS JOIN LATERAL public.legacy_software_rows(r.source_id,r.object_id,r.data) s
 WHERE r.source_id IN ('intune_devices','defender_devices') AND r.collection='Resources';
INSERT INTO source_device_people SELECT r.row_id,r.tenant_id,r.object_id,p.user_id,p.role FROM source_records r CROSS JOIN LATERAL public.device_people(r.data) p
 WHERE r.source_id='entra_devices' AND r.collection='Resources';
CREATE TRIGGER source_device_links_insert AFTER INSERT ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('entra_devices','intune_devices','defender_devices') AND NEW.collection='Resources') EXECUTE FUNCTION public.maintain_device_links();
CREATE TRIGGER source_device_links_update AFTER UPDATE ON source_records FOR EACH ROW
 WHEN ((NEW.source_id IN ('entra_devices','intune_devices','defender_devices') AND NEW.collection='Resources') OR (OLD.source_id IN ('entra_devices','intune_devices','defender_devices') AND OLD.collection='Resources')) EXECUTE FUNCTION public.maintain_device_links();
-- References and dates only: never duplicate the multi-million-row binary payload.
CREATE TABLE source_hardware_contributions (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 summary_id uuid NOT NULL,first_seen timestamptz,last_seen timestamptz,active boolean NOT NULL
);
CREATE INDEX source_hardware_group_idx ON source_hardware_contributions(summary_id) WHERE active;
CREATE TABLE source_hardware_summaries (
 id uuid PRIMARY KEY,source_id text NOT NULL,collection text NOT NULL,tenant_id text NOT NULL,
 inventory_id text NOT NULL,data jsonb NOT NULL,observations bigint NOT NULL,sample_row_id bigint NOT NULL
);
CREATE INDEX source_hardware_device_idx ON source_hardware_summaries(source_id,collection,tenant_id,inventory_id);
INSERT INTO source_hardware_contributions
 SELECT row_id,public.hardware_key(tenant_id,source_id,object_id,data),nullif(data->>'FirstSeen','')::timestamptz,nullif(data->>'LastSeen','')::timestamptz,retired_at IS NULL
 FROM source_records WHERE (source_id='defender_peripherals' AND collection='Peripherals') OR (source_id='defender_software_evidence' AND collection='BinaryEvidence');
INSERT INTO source_hardware_summaries
 SELECT g.summary_id,r.source_id,r.collection,r.tenant_id,coalesce(r.data->>'DeviceId',r.parent_id),
 public.hardware_identity(r.source_id,r.object_id,r.data)||jsonb_build_object('FirstSeen',g.first_seen,'LastSeen',g.last_seen),g.observations,g.row_id
 FROM (SELECT summary_id,min(row_id) row_id,min(first_seen) first_seen,max(last_seen) last_seen,count(*) observations
 FROM source_hardware_contributions WHERE active GROUP BY summary_id) g JOIN source_records r ON r.row_id=g.row_id;
CREATE TRIGGER source_hardware_group AFTER INSERT OR UPDATE OR DELETE ON source_hardware_contributions FOR EACH ROW EXECUTE FUNCTION public.maintain_hardware_group();
CREATE TRIGGER source_hardware_insert AFTER INSERT ON source_records FOR EACH ROW
 WHEN ((NEW.source_id='defender_peripherals' AND NEW.collection='Peripherals') OR (NEW.source_id='defender_software_evidence' AND NEW.collection='BinaryEvidence')) EXECUTE FUNCTION public.maintain_hardware_record();
CREATE TRIGGER source_hardware_update AFTER UPDATE ON source_records FOR EACH ROW
 WHEN ((NEW.source_id='defender_peripherals' AND NEW.collection='Peripherals') OR (NEW.source_id='defender_software_evidence' AND NEW.collection='BinaryEvidence')
 OR (OLD.source_id='defender_peripherals' AND OLD.collection='Peripherals') OR (OLD.source_id='defender_software_evidence' AND OLD.collection='BinaryEvidence')) EXECUTE FUNCTION public.maintain_hardware_record();
ANALYZE source_hardware_contributions;
ANALYZE source_hardware_summaries;

CREATE INDEX source_device_link_idx ON source_device_profiles(source_id,collection,tenant_id,lower(CASE source_id WHEN 'intune_devices' THEN data->>'AzureADDeviceId' ELSE data->>'AadDeviceId' END)) WHERE retired_at IS NULL;
ANALYZE source_device_people;
ANALYZE source_legacy_software;

DO $migration$ DECLARE t record; ddl text := $schema$LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_legacy_software (
 row_id bigint REFERENCES source_records(row_id) ON DELETE CASCADE,slot bigint,data jsonb NOT NULL,PRIMARY KEY(row_id,slot)
);
CREATE TABLE source_device_people (
 row_id bigint REFERENCES source_records(row_id) ON DELETE CASCADE,tenant_id text NOT NULL,device_id text NOT NULL,user_id text NOT NULL,role text NOT NULL,
 PRIMARY KEY(row_id,user_id,role)
);
CREATE INDEX source_device_people_user_idx ON source_device_people(tenant_id,user_id,device_id);
INSERT INTO source_legacy_software SELECT r.row_id,s.slot,s.data FROM source_records r CROSS JOIN LATERAL public.legacy_software_rows(r.source_id,r.object_id,r.data) s
 WHERE r.source_id IN ('intune_devices','defender_devices') AND r.collection='Resources';
INSERT INTO source_device_people SELECT r.row_id,r.tenant_id,r.object_id,p.user_id,p.role FROM source_records r CROSS JOIN LATERAL public.device_people(r.data) p
 WHERE r.source_id='entra_devices' AND r.collection='Resources';
CREATE TRIGGER source_device_links_insert AFTER INSERT ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('entra_devices','intune_devices','defender_devices') AND NEW.collection='Resources') EXECUTE FUNCTION public.maintain_device_links();
CREATE TRIGGER source_device_links_update AFTER UPDATE ON source_records FOR EACH ROW
 WHEN ((NEW.source_id IN ('entra_devices','intune_devices','defender_devices') AND NEW.collection='Resources') OR (OLD.source_id IN ('entra_devices','intune_devices','defender_devices') AND OLD.collection='Resources')) EXECUTE FUNCTION public.maintain_device_links();
-- References and dates only: never duplicate the multi-million-row binary payload.
CREATE TABLE source_hardware_contributions (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 summary_id uuid NOT NULL,first_seen timestamptz,last_seen timestamptz,active boolean NOT NULL
);
CREATE INDEX source_hardware_group_idx ON source_hardware_contributions(summary_id) WHERE active;
CREATE TABLE source_hardware_summaries (
 id uuid PRIMARY KEY,source_id text NOT NULL,collection text NOT NULL,tenant_id text NOT NULL,
 inventory_id text NOT NULL,data jsonb NOT NULL,observations bigint NOT NULL,sample_row_id bigint NOT NULL
);
CREATE INDEX source_hardware_device_idx ON source_hardware_summaries(source_id,collection,tenant_id,inventory_id);
INSERT INTO source_hardware_contributions
 SELECT row_id,public.hardware_key(tenant_id,source_id,object_id,data),nullif(data->>'FirstSeen','')::timestamptz,nullif(data->>'LastSeen','')::timestamptz,retired_at IS NULL
 FROM source_records WHERE (source_id='defender_peripherals' AND collection='Peripherals') OR (source_id='defender_software_evidence' AND collection='BinaryEvidence');
INSERT INTO source_hardware_summaries
 SELECT g.summary_id,r.source_id,r.collection,r.tenant_id,coalesce(r.data->>'DeviceId',r.parent_id),
 public.hardware_identity(r.source_id,r.object_id,r.data)||jsonb_build_object('FirstSeen',g.first_seen,'LastSeen',g.last_seen),g.observations,g.row_id
 FROM (SELECT summary_id,min(row_id) row_id,min(first_seen) first_seen,max(last_seen) last_seen,count(*) observations
 FROM source_hardware_contributions WHERE active GROUP BY summary_id) g JOIN source_records r ON r.row_id=g.row_id;
CREATE TRIGGER source_hardware_group AFTER INSERT OR UPDATE OR DELETE ON source_hardware_contributions FOR EACH ROW EXECUTE FUNCTION public.maintain_hardware_group();
CREATE TRIGGER source_hardware_insert AFTER INSERT ON source_records FOR EACH ROW
 WHEN ((NEW.source_id='defender_peripherals' AND NEW.collection='Peripherals') OR (NEW.source_id='defender_software_evidence' AND NEW.collection='BinaryEvidence')) EXECUTE FUNCTION public.maintain_hardware_record();
CREATE TRIGGER source_hardware_update AFTER UPDATE ON source_records FOR EACH ROW
 WHEN ((NEW.source_id='defender_peripherals' AND NEW.collection='Peripherals') OR (NEW.source_id='defender_software_evidence' AND NEW.collection='BinaryEvidence')
 OR (OLD.source_id='defender_peripherals' AND OLD.collection='Peripherals') OR (OLD.source_id='defender_software_evidence' AND OLD.collection='BinaryEvidence')) EXECUTE FUNCTION public.maintain_hardware_record();
ANALYZE source_hardware_contributions;
ANALYZE source_hardware_summaries;

CREATE INDEX source_device_link_idx ON source_device_profiles(source_id,collection,tenant_id,lower(CASE source_id WHEN 'intune_devices' THEN data->>'AzureADDeviceId' ELSE data->>'AadDeviceId' END)) WHERE retired_at IS NULL;
ANALYZE source_device_people;
ANALYZE source_legacy_software;
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\msource_hardware_contributions\M',quote_ident(t.prefix || '_source_hardware_contributions'),'g'),'\msource_hardware_summaries\M',quote_ident(t.prefix || '_source_hardware_summaries'),'g'),'\msource_hardware_group_idx\M',quote_ident(t.prefix || '_source_hardware_group_idx'),'g'),'\msource_hardware_device_idx\M',quote_ident(t.prefix || '_source_hardware_device_idx'),'g'),'\msource_device_people\M',quote_ident(t.prefix || '_source_device_people'),'g'),'\msource_legacy_software\M',quote_ident(t.prefix || '_source_legacy_software'),'g'),'\msource_device_people_user_idx\M',quote_ident(t.prefix || '_source_device_people_user_idx'),'g'),'\msource_device_link_idx\M',quote_ident(t.prefix || '_source_device_link_idx'),'g'),'\msource_device_profiles\M',quote_ident(t.prefix || '_source_device_profiles'),'g'),'\msource_records\M',quote_ident(t.prefix || '_source_records'),'g');
  END IF;
 END LOOP;
END $migration$;
