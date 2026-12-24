-- Legacy duplicates collapse once at publication, before any page request.
UPDATE source_records SET data=data||'{"InstalledSoftware":[{"id":"legacy","displayName":"Legacy","version":"1"},{"id":"legacy","displayName":"Legacy","version":"1"}]}' WHERE tenant_id='endpoint-index' AND object_id='intune-one';
DO $test$ BEGIN
 IF (SELECT count(*) FROM endpoint_installations WHERE tenant_id='endpoint-index')<>1 THEN RAISE EXCEPTION 'Legacy duplicates were not collapsed'; END IF;
END $test$;
-- Multiple installations and inventory sources can support the same release.
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data)
 SELECT 'defender_devices','SoftwareInstallations',62000+n,'endpoint-index','install-'||n,'defender-one',jsonb_build_object('id','install-'||n,'release_id','release-'||(n%10),'name','Software '||(n%10),'version','1.0','source','defender_devices','source_priority',1,'inventory_id','defender-one') FROM generate_series(1,500) n;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
 ('intune_devices','SoftwareInstallations',63001,'endpoint-index','intune-install','intune-one','{"id":"intune-install","release_id":"release-1","name":"Intune software name","version":"1.0","source":"intune_devices","source_priority":2,"inventory_id":"intune-one"}');
DO $test$ BEGIN
 IF (SELECT count(*) FROM endpoint_installations WHERE tenant_id='endpoint-index')<>501 OR
 EXISTS(SELECT 1 FROM endpoint_installations WHERE data->>'name'='Legacy') OR
 (SELECT data->>'name' FROM endpoint_releases WHERE release_id='release-1')<>'Software 1' OR
 (SELECT devices FROM endpoint_releases WHERE release_id='release-1')<>1 OR
 (SELECT data->>'sources' FROM endpoint_releases WHERE release_id='release-1')<>'defender_devices, intune_devices' THEN
 RAISE EXCEPTION 'Release count, legacy precedence, source provenance or Defender preference changed'; END IF;
END $test$;
SAVEPOINT software_change;
UPDATE source_records SET retired_at=now() WHERE tenant_id='endpoint-index' AND collection='SoftwareInstallations' AND source_id='defender_devices' AND data->>'release_id'='release-1';
DO $test$ BEGIN
 IF (SELECT data->>'name' FROM endpoint_releases WHERE release_id='release-1')<>'Intune software name' OR
 (SELECT devices FROM endpoint_releases WHERE release_id='release-1')<>1 THEN
 RAISE EXCEPTION 'Preferred source retirement lost surviving installation'; END IF;
END $test$;
UPDATE source_records SET data=data||'{"release_id":"release-new","name":"New version","version":"2.0"}' WHERE tenant_id='endpoint-index' AND object_id='intune-install';
DO $test$ BEGIN
 IF EXISTS(SELECT 1 FROM endpoint_releases WHERE release_id='release-1') OR
 (SELECT devices FROM endpoint_releases WHERE release_id='release-new')<>1 THEN
 RAISE EXCEPTION 'Version correction retained old release references'; END IF;
END $test$;
ROLLBACK TO software_change;
SAVEPOINT software_identity;
UPDATE source_records SET data=data||'{"DisplayName":"Renamed"}' WHERE tenant_id='endpoint-index' AND object_id='endpoint-one';
DO $test$ BEGIN
 IF EXISTS(SELECT 1 FROM endpoint_installations WHERE tenant_id='endpoint-index' AND data->>'device_name'<>'Renamed') OR
 (SELECT count(*) FROM endpoint_installations WHERE tenant_id='endpoint-index')<>501 THEN
 RAISE EXCEPTION 'Device metadata change lost installations or retained old name'; END IF;
END $test$;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
 ('entra_devices','Resources',63002,'endpoint-index','duplicate-endpoint','','{"DeviceId":"key-one"}');
DO $test$ BEGIN
 IF EXISTS(SELECT 1 FROM endpoint_installations WHERE tenant_id='endpoint-index') OR EXISTS(SELECT 1 FROM endpoint_releases WHERE release_id LIKE 'release-%') THEN
 RAISE EXCEPTION 'Ambiguous identity retained software links'; END IF;
 IF (SELECT count(*) FROM source_records WHERE tenant_id='endpoint-index' AND collection='SoftwareInstallations')<>501 THEN RAISE EXCEPTION 'Accepted software history changed'; END IF;
END $test$;
ROLLBACK TO software_identity;
