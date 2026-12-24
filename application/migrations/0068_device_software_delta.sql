-- No backfill: the first accepted software publication establishes its digest.
-- Parent hardware/heartbeat changes do not invalidate unchanged software.
CREATE FUNCTION public.device_software_inputs(body jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT jsonb_build_array(body->'Id',body->'InstalledSoftware',body->'SoftwareInventory',body->'EntraObjectId',body->'AzureADDeviceId',body->'AadDeviceId',body->'DeviceName',body->'ComputerDnsName',body->'OsPlatform')
$fn$;
CREATE FUNCTION public.invalidate_device_software_state() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records'));changes text;predicate text;
BEGIN
 IF TG_OP='INSERT' THEN
  changes:='SELECT source_id,tenant_id,CASE WHEN collection=''Resources'' THEN object_id ELSE parent_id END device_id FROM new_rows WHERE collection IN (''Resources'',''Software'',''SoftwareReleases'',''SoftwareInstallations'',''SoftwareEvidence'')';
 ELSIF TG_OP='DELETE' THEN
  changes:='SELECT source_id,tenant_id,CASE WHEN collection=''Resources'' THEN object_id ELSE parent_id END device_id FROM old_rows WHERE collection IN (''Resources'',''Software'',''SoftwareReleases'',''SoftwareInstallations'',''SoftwareEvidence'')';
 ELSE
  predicate:='CASE WHEN n.source_id IN (''intune_devices'',''defender_devices'') OR o.source_id IN (''intune_devices'',''defender_devices'') THEN (n.collection IN (''Software'',''SoftwareReleases'',''SoftwareInstallations'',''SoftwareEvidence'') OR o.collection IN (''Software'',''SoftwareReleases'',''SoftwareInstallations'',''SoftwareEvidence'') OR ((n.collection=''Resources'' OR o.collection=''Resources'') AND ((n.source_id,n.tenant_id,n.object_id,n.collection,n.retired_at) IS DISTINCT FROM (o.source_id,o.tenant_id,o.object_id,o.collection,o.retired_at) OR public.device_software_inputs(n.data) IS DISTINCT FROM public.device_software_inputs(o.data)))) ELSE false END';
  changes:='SELECT n.source_id,n.tenant_id,CASE WHEN n.collection=''Resources'' THEN n.object_id ELSE n.parent_id END device_id FROM new_rows n JOIN old_rows o USING(row_id) WHERE '||predicate||' UNION SELECT o.source_id,o.tenant_id,CASE WHEN o.collection=''Resources'' THEN o.object_id ELSE o.parent_id END device_id FROM new_rows n JOIN old_rows o USING(row_id) WHERE '||predicate;
 END IF;
 EXECUTE format('DELETE FROM %I.%I s USING (SELECT DISTINCT source_id,tenant_id,device_id FROM (%s) a WHERE source_id IN (''intune_devices'',''defender_devices'')) a WHERE s.source_id=a.source_id AND s.tenant_id=a.tenant_id AND s.device_id=a.device_id',TG_TABLE_SCHEMA,p||'source_device_software_state',changes);
 RETURN NULL;
END $fn$;
CREATE TABLE source_device_software_state (
 source_id text NOT NULL REFERENCES source_documents(id) ON DELETE CASCADE,
 tenant_id text NOT NULL,device_id text NOT NULL,digest text NOT NULL,
 PRIMARY KEY(source_id,tenant_id,device_id)
);
CREATE TRIGGER device_software_state_insert AFTER INSERT ON source_records REFERENCING NEW TABLE new_rows FOR EACH STATEMENT EXECUTE FUNCTION public.invalidate_device_software_state();
CREATE TRIGGER device_software_state_update AFTER UPDATE ON source_records REFERENCING OLD TABLE old_rows NEW TABLE new_rows FOR EACH STATEMENT EXECUTE FUNCTION public.invalidate_device_software_state();
CREATE TRIGGER device_software_state_delete AFTER DELETE ON source_records REFERENCING OLD TABLE old_rows FOR EACH STATEMENT EXECUTE FUNCTION public.invalidate_device_software_state();

DO $migration$ DECLARE t record; ddl text:=$schema$CREATE TABLE source_device_software_state (
 source_id text NOT NULL REFERENCES source_documents(id) ON DELETE CASCADE,
 tenant_id text NOT NULL,device_id text NOT NULL,digest text NOT NULL,
 PRIMARY KEY(source_id,tenant_id,device_id)
);
CREATE TRIGGER device_software_state_insert AFTER INSERT ON source_records REFERENCING NEW TABLE new_rows FOR EACH STATEMENT EXECUTE FUNCTION public.invalidate_device_software_state();
CREATE TRIGGER device_software_state_update AFTER UPDATE ON source_records REFERENCING OLD TABLE old_rows NEW TABLE new_rows FOR EACH STATEMENT EXECUTE FUNCTION public.invalidate_device_software_state();
CREATE TRIGGER device_software_state_delete AFTER DELETE ON source_records REFERENCING OLD TABLE old_rows FOR EACH STATEMENT EXECUTE FUNCTION public.invalidate_device_software_state();
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix||'_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(ddl,'\msource_device_software_state\M',quote_ident(t.prefix||'_source_device_software_state'),'g'),'\msource_documents\M',quote_ident(t.prefix||'_source_documents'),'g'),'\msource_records\M',quote_ident(t.prefix||'_source_records'),'g');
  END IF;
 END LOOP;
END $migration$;
