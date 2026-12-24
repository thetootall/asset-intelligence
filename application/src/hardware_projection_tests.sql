INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES
 ('defender_software_evidence','Hardware index fixture','Fixture','fixture','{}'),
 ('defender_peripherals','Hardware index fixture','Fixture','fixture','{}') ON CONFLICT(id) DO NOTHING;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
 ('defender_software_evidence','BinaryEvidence',401,'hardware-fixture','day-one','device-one','{"DeviceId":"device-one","FileName":"app.exe","FolderPath":"C:/app","SHA256":"hash-one","ProcessVersionInfoProductVersion":"1.0","FirstSeen":"2026-11-01T12:00:00Z","LastSeen":"2026-11-01T13:00:00Z"}'),
 ('defender_software_evidence','BinaryEvidence',402,'hardware-fixture','day-two','device-one','{"DeviceId":"device-one","FileName":"app.exe","FolderPath":"C:/app","SHA256":"hash-one","ProcessVersionInfoProductVersion":"1.0","FirstSeen":"2026-11-02T12:00:00Z","LastSeen":"2026-11-02T13:00:00Z"}'),
 ('defender_software_evidence','BinaryEvidence',403,'hardware-fixture','other-hash','device-one','{"DeviceId":"device-one","FileName":"app.exe","FolderPath":"C:/app","SHA256":"hash-two","ProcessVersionInfoProductVersion":"1.0","LastSeen":"2026-11-02T13:00:00Z"}'),
 ('defender_software_evidence','BinaryEvidence',404,'hardware-other','day-one','device-one','{"DeviceId":"device-one","FileName":"app.exe","FolderPath":"C:/app","SHA256":"hash-one","ProcessVersionInfoProductVersion":"1.0","LastSeen":"2026-11-02T13:00:00Z"}'),
 ('defender_peripherals','Peripherals',405,'hardware-fixture','usb-one','partition-one','{"DeviceId":"device-one","PeripheralId":"usb-id","Model":"Dock","SerialNumber":"serial-one","FirstSeen":"2026-11-01T00:00:00Z","LastSeen":"2026-11-01T13:00:00Z"}'),
 ('defender_peripherals','Peripherals',406,'hardware-fixture','usb-two','partition-two','{"DeviceId":"device-one","PeripheralId":"usb-id","Model":"Dock","SerialNumber":"serial-one","FirstSeen":"2026-11-02T00:00:00Z","LastSeen":"2026-11-02T13:00:00Z"}');
DO $test$ BEGIN
 IF (SELECT count(*) FROM source_hardware_summaries WHERE tenant_id='hardware-fixture' AND collection='BinaryEvidence')<>2
 OR (SELECT observations FROM source_hardware_summaries WHERE tenant_id='hardware-fixture' AND data->>'SHA256'='hash-one')<>2
 OR (SELECT count(*) FROM source_hardware_summaries WHERE tenant_id='hardware-fixture' AND collection='Peripherals')<>1 THEN
 RAISE EXCEPTION 'Hardware summaries lost identity, hash, tenant or day contributions'; END IF;
 IF (SELECT (data->>'LastSeen')::timestamptz FROM source_hardware_summaries WHERE tenant_id='hardware-fixture' AND data->>'SHA256'='hash-one')<>'2026-11-02T13:00:00Z'::timestamptz THEN
 RAISE EXCEPTION 'Hardware last observation changed'; END IF;
END $test$;
SAVEPOINT hardware_correction;
UPDATE source_records SET data=jsonb_set(data,'{SHA256}','"hash-two"') WHERE tenant_id='hardware-fixture' AND object_id='day-two';
DO $test$ BEGIN
 IF (SELECT observations FROM source_hardware_summaries WHERE tenant_id='hardware-fixture' AND data->>'SHA256'='hash-two')<>2
 OR (SELECT (data->>'LastSeen')::timestamptz FROM source_hardware_summaries WHERE tenant_id='hardware-fixture' AND data->>'SHA256'='hash-one')<>'2026-11-01T13:00:00Z'::timestamptz THEN
 RAISE EXCEPTION 'Hardware correction did not move contribution'; END IF;
END $test$;
UPDATE source_records SET retired_at=now() WHERE tenant_id='hardware-fixture' AND object_id IN ('day-two','other-hash');
DO $test$ BEGIN
 IF EXISTS(SELECT 1 FROM source_hardware_summaries WHERE tenant_id='hardware-fixture' AND data->>'SHA256'='hash-two') THEN
 RAISE EXCEPTION 'Fully retired hardware identity remains current'; END IF;
 IF (SELECT count(*) FROM source_records WHERE tenant_id='hardware-fixture')<>5 THEN
 RAISE EXCEPTION 'Hardware history changed'; END IF;
END $test$;
ROLLBACK TO hardware_correction;
INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES
 ('entra_devices','Device link fixture','Fixture','fixture','{}'),
 ('intune_devices','Legacy software fixture','Fixture','fixture','{}') ON CONFLICT(id) DO NOTHING;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
 ('entra_devices','Resources',410,'hardware-fixture','entra-one','','{"Id":"entra-one","DeviceId":"device-one","RegisteredUsers":[{"id":"PERSON-ONE","@odata.type":"#microsoft.graph.user"}],"RegisteredOwners":[{"id":"person-one","@odata.type":"#microsoft.graph.user"},{"id":"group-one","@odata.type":"#microsoft.graph.group"}]}'),
 ('intune_devices','Resources',411,'hardware-fixture','intune-one','','{"Id":"intune-one","InstalledSoftware":[{"id":"app-one","displayName":"Example","version":"1.0"},{"id":"app-one","displayName":"Example","version":"2.0"}]}');
DO $test$ BEGIN
 IF (SELECT count(*) FROM source_device_people WHERE tenant_id='hardware-fixture' AND user_id='person-one')<>2 OR EXISTS(SELECT 1 FROM source_device_people WHERE user_id='group-one') THEN
 RAISE EXCEPTION 'Device people index lost role or object-type semantics'; END IF;
 IF (SELECT count(*) FROM source_legacy_software s JOIN source_records r ON r.row_id=s.row_id WHERE r.tenant_id='hardware-fixture')<>2 THEN
 RAISE EXCEPTION 'Legacy software was not normalized'; END IF;
END $test$;
SAVEPOINT device_links_correction;
UPDATE source_records SET data=jsonb_set(data,'{InstalledSoftware}','[{"id":"app-one","displayName":"Example","version":"3.0"}]') WHERE tenant_id='hardware-fixture' AND object_id='intune-one';
UPDATE source_records SET data=data || '{"RegisteredUsers":[],"RegisteredOwners":[]}' WHERE tenant_id='hardware-fixture' AND object_id='entra-one';
DO $test$ BEGIN
 IF EXISTS(SELECT 1 FROM source_device_people WHERE tenant_id='hardware-fixture') OR (SELECT count(*) FROM source_legacy_software s JOIN source_records r ON r.row_id=s.row_id WHERE r.tenant_id='hardware-fixture')<>1 THEN
 RAISE EXCEPTION 'Device link correction retained old derived rows'; END IF;
END $test$;
ROLLBACK TO device_links_correction;
