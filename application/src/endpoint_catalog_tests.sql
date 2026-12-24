INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES
 ('entra_devices','Endpoint index fixture','Fixture','fixture','{}'),
 ('intune_devices','Endpoint index fixture','Fixture','fixture','{}'),
 ('defender_devices','Endpoint index fixture','Fixture','fixture','{}') ON CONFLICT(id) DO NOTHING;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
 ('entra_devices','Resources',61001,'endpoint-index','endpoint-one','','{"DeviceId":"KEY-ONE","DisplayName":"Example","RegisteredOwners":[{"userPrincipalName":"owner@example.invalid"}]}'),
 ('intune_devices','Resources',61002,'endpoint-index','intune-one','','{"AzureADDeviceId":"key-one","Model":"Model 1","SerialNumber":"serial-1","PhysicalMemoryInBytes":8192,"TotalStorageSpaceInBytes":1000,"FreeStorageSpaceInBytes":400,"PrimaryUsers":[{"userPrincipalName":"primary@example.invalid"}]}'),
 ('defender_devices','Resources',61003,'endpoint-index','defender-one','','{"AadDeviceId":"Key-One","RiskScore":"Low","LastSeen":"2026-11-17T00:00:00Z"}'),
 ('entra_devices','Resources',61004,'endpoint-index','no-key','','{"DisplayName":"Unknown"}'),
 ('entra_devices','Resources',61005,'endpoint-index','zero-key','','{"DeviceId":"00000000-0000-0000-0000-000000000000"}'),
 ('defender_devices','Resources',61006,'endpoint-index','zero-inventory','','{"AadDeviceId":"00000000-0000-0000-0000-000000000000"}'),
 ('defender_devices','Resources',61007,'endpoint-other','foreign-inventory','','{"AadDeviceId":"key-one"}');
DO $test$ BEGIN
 IF (SELECT count(*) FROM endpoint_inventory_links WHERE tenant_id='endpoint-index')<>2 OR
 (SELECT data->>'coverage' FROM endpoint_device_index WHERE endpoint_id='endpoint-one')<>'Intune and Defender' OR
 (SELECT (data->>'storage_used_bytes')::int FROM endpoint_device_index WHERE endpoint_id='endpoint-one')<>600 OR
 EXISTS(SELECT 1 FROM endpoint_inventory_links WHERE inventory_id IN('zero-inventory','foreign-inventory')) THEN
 RAISE EXCEPTION 'Device identity, tenant, storage or zero-key isolation changed'; END IF;
END $test$;
SAVEPOINT endpoint_index_changes;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
 ('entra_devices','Resources',61008,'endpoint-index','ambiguous','','{"DeviceId":"key-one"}');
DO $test$ BEGIN
 IF EXISTS(SELECT 1 FROM endpoint_inventory_links WHERE tenant_id='endpoint-index') OR
 EXISTS(SELECT 1 FROM endpoint_device_index WHERE tenant_id='endpoint-index' AND data->>'coverage'<>'Entra only') THEN
 RAISE EXCEPTION 'Ambiguous directory identity acquired inventory'; END IF;
END $test$;
UPDATE source_records SET retired_at=now() WHERE tenant_id='endpoint-index' AND object_id='ambiguous';
DO $test$ BEGIN
 IF (SELECT count(*) FROM endpoint_inventory_links WHERE tenant_id='endpoint-index')<>2 OR
 EXISTS(SELECT 1 FROM endpoint_device_index WHERE endpoint_id='ambiguous') THEN
 RAISE EXCEPTION 'Directory retirement did not restore unique match'; END IF;
END $test$;
UPDATE source_records SET data=data || '{"AzureADDeviceId":"other-key"}' WHERE tenant_id='endpoint-index' AND object_id='intune-one';
DO $test$ BEGIN
 IF (SELECT data->>'coverage' FROM endpoint_device_index WHERE endpoint_id='endpoint-one')<>'Defender only' OR
 (SELECT data->>'model' FROM endpoint_device_index WHERE endpoint_id='endpoint-one') IS NOT NULL THEN
 RAISE EXCEPTION 'Inventory identity correction retained stale scalar or link'; END IF;
END $test$;
UPDATE source_records SET retired_at=now() WHERE tenant_id='endpoint-index' AND object_id='defender-one';
DO $test$ BEGIN
 IF (SELECT data->>'coverage' FROM endpoint_device_index WHERE endpoint_id='endpoint-one')<>'Entra only' THEN
 RAISE EXCEPTION 'Inventory retirement retained link'; END IF;
END $test$;
ROLLBACK TO endpoint_index_changes;
DO $test$ BEGIN
 IF (SELECT data->>'coverage' FROM endpoint_device_index WHERE endpoint_id='endpoint-one')<>'Intune and Defender' OR
 (SELECT count(*) FROM source_records WHERE tenant_id='endpoint-index')<>6 THEN
 RAISE EXCEPTION 'Rollback failed or accepted evidence changed'; END IF;
END $test$;
