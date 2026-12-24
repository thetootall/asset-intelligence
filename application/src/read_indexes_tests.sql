INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES
 ('access','Read index fixture','Fixture','fixture','{"collection_status":"Complete","collection_contract_version":2}'),
 ('enterprise','Read index fixture','Fixture','fixture','{"collection_status":"Complete","collection_contract_version":2}')
 ON CONFLICT(id) DO UPDATE SET metadata=EXCLUDED.metadata;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
 ('access','SignInEvents',100,'read-index-fixture','event-one','app-one','{"Date":"2026-11-01","UserId":"user-one","Successful":true,"CreatedDateTime":"2026-11-01T01:00:00Z","ErrorCode":0}'),
 ('access','SignInEvents',101,'read-index-fixture','event-one','app-one','{"Date":"2026-11-01","UserId":"user-one","Successful":true,"CreatedDateTime":"2026-11-01T01:00:00Z","ErrorCode":0}'),
 ('access','SignInEvents',102,'read-index-fixture','event-two','app-one','{"Date":"2026-11-01","CreatedDateTime":"2026-11-01T02:00:00Z"}'),
 ('access','SignInEvents',103,'read-index-fixture','event-three','app-one','{"Date":"2026-11-01","UserId":"user-one","Successful":false,"CreatedDateTime":"2026-11-01T03:00:00Z","ErrorCode":500}'),
 ('access','SignInEvents',104,'read-index-fixture','event-old','app-one','{"Date":"2026-09-01","UserId":"user-one","Successful":true}'),
 ('access','SignInEvents',105,'read-index-other','event-one','app-one','{"Date":"2026-11-01","UserId":"user-one","Successful":true}');
DO $test$ BEGIN
 IF (SELECT sum(event_count) FROM source_signin_days WHERE tenant_id='read-index-fixture' AND activity_date='2026-11-01')<>3
 OR (SELECT sum(successful_count) FROM source_signin_days WHERE tenant_id='read-index-fixture' AND activity_date='2026-11-01')<>1
 OR (SELECT sum(failed_count) FROM source_signin_days WHERE tenant_id='read-index-fixture' AND activity_date='2026-11-01')<>1 THEN
  RAISE EXCEPTION 'Duplicate identity, unknown outcome or date/tenant scope changed counts'; END IF;
END $test$;
INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES
 ('users','Compact profile fixture','Fixture','fixture','{"collection_status":"Complete","collection_contract_version":2}'),
 ('groups','Compact profile fixture','Fixture','fixture','{"collection_status":"Complete","collection_contract_version":2}') ON CONFLICT(id) DO UPDATE SET metadata=EXCLUDED.metadata;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
 ('users','Users',200,'read-index-fixture','person-fixture','','{"Id":"person-fixture","DisplayName":"  Test   Person ","UserPrincipalName":"Person@Example.invalid","Mail":"Alias@example.invalid","Department":"Finance","raw":{"wide":"payload"}}'),
 ('groups','Resources',201,'read-index-fixture','group-fixture','','{"Id":"group-fixture","DisplayName":"Group","MemberCount":1,"Members":[{"Id":"person-fixture"}]}'),
 ('groups','Members',202,'read-index-fixture','person-fixture','group-fixture','{"Id":"person-fixture","MemberType":"user"}');
DO $test$ BEGIN
 IF NOT EXISTS(SELECT 1 FROM source_entity_current WHERE tenant_id='read-index-fixture' AND name_key='test person' AND upn_key='person@example.invalid' AND mail_key='alias@example.invalid' AND data->>'Department'='Finance' AND NOT(data ? 'raw')) THEN
 RAISE EXCEPTION 'Compact person identity/fields changed'; END IF;
 IF EXISTS(SELECT 1 FROM source_entity_current WHERE source_id='groups' AND collection='Resources' AND tenant_id='read-index-fixture' AND data ? 'Members') THEN
 RAISE EXCEPTION 'Group profile still embeds member inventory'; END IF;
 IF NOT EXISTS(SELECT 1 FROM source_entity_current WHERE source_id='groups' AND collection='Members' AND tenant_id='read-index-fixture' AND parent_id='group-fixture' AND object_id='person-fixture') THEN
 RAISE EXCEPTION 'Normalized membership missing'; END IF;
 IF EXISTS(SELECT 1 FROM source_entity_current WHERE collection='SignInEvents') THEN
 RAISE EXCEPTION 'Event history entered catalog index'; END IF;
END $test$;
SAVEPOINT profile_correction;
UPDATE source_records SET data=jsonb_set(data,'{UserPrincipalName}','"Changed@example.invalid"') WHERE tenant_id='read-index-fixture' AND object_id='person-fixture' AND source_id='users';
DO $test$ BEGIN
 IF NOT EXISTS(SELECT 1 FROM source_entity_current WHERE tenant_id='read-index-fixture' AND upn_key='changed@example.invalid') THEN
 RAISE EXCEPTION 'Profile correction not indexed'; END IF;
END $test$;
UPDATE source_records SET retired_at=now() WHERE tenant_id='read-index-fixture' AND object_id='person-fixture' AND source_id='users';
DO $test$ BEGIN
 IF EXISTS(SELECT 1 FROM source_entity_current WHERE tenant_id='read-index-fixture' AND upn_key='changed@example.invalid') THEN
 RAISE EXCEPTION 'Retired person remains current'; END IF;
 IF NOT EXISTS(SELECT 1 FROM source_records WHERE tenant_id='read-index-fixture' AND object_id='person-fixture' AND source_id='users' AND data ? 'raw') THEN
 RAISE EXCEPTION 'Raw person evidence was changed'; END IF;
END $test$;
ROLLBACK TO profile_correction;
INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES ('entra_soa','Authority fixture','Fixture','fixture','{}') ON CONFLICT(id) DO NOTHING;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data)
 VALUES('entra_soa','Resources',250,'read-index-fixture','entra_soa','','{"Id":"entra_soa","ObservedAt":"2026-11-01T00:00:00Z","Records":[{"Id":"person-fixture","Kind":"user","IsCloudManaged":true},{"Id":"group-fixture","Kind":"group","IsCloudManaged":false}]}');
DO $test$ BEGIN
 IF (SELECT count(*) FROM source_authority_records WHERE tenant_id='read-index-fixture')<>2 OR EXISTS(SELECT 1 FROM source_entity_current WHERE tenant_id='read-index-fixture' AND source_id='entra_soa' AND data ? 'Records') THEN
 RAISE EXCEPTION 'Authority bundle was not normalized'; END IF;
END $test$;
SAVEPOINT authority_correction;
UPDATE source_records SET data=jsonb_set(data,'{Records}','[{"Id":"person-fixture","Kind":"user","IsCloudManaged":false}]') WHERE source_id='entra_soa' AND tenant_id='read-index-fixture';
DO $test$ BEGIN
 IF (SELECT count(*) FROM source_authority_records WHERE tenant_id='read-index-fixture')<>1 OR (SELECT data->'IsCloudManaged' FROM source_authority_records WHERE tenant_id='read-index-fixture')<>'false'::jsonb THEN
 RAISE EXCEPTION 'Authority correction retained stale projection'; END IF;
END $test$;
ROLLBACK TO authority_correction;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
 ('access','Records',301,'dashboard-fixture','principal-a','','{"AppId":"app-a","DisplayName":"Example"}'),
 ('access','Records',302,'dashboard-fixture','principal-duplicate','','{"AppId":"app-a","DisplayName":"Duplicate principal"}'),
 ('enterprise','Resources',303,'dashboard-fixture','principal-a','','{"AppId":"app-a","DisplayName":"Example"}'),
 ('users','Users',304,'dashboard-fixture','person-a','','{"Id":"person-a","UserPrincipalName":"person@Example.invalid"}'),
 ('access','SignInEvents',305,'dashboard-fixture','dashboard-one','app-a','{"Date":"2026-11-01","CreatedDateTime":"2026-11-01T12:00:00.123Z","UserId":"person-a","Successful":true}'),
 ('access','SignInEvents',306,'dashboard-fixture','dashboard-two','app-a','{"Date":"2026-11-02","CreatedDateTime":"2026-11-02T12:00:00Z","UserId":"person-a","Successful":true}'),
 ('access','SignInEvents',307,'dashboard-fixture','dashboard-three','app-a','{"Date":"2026-11-02","CreatedDateTime":"2026-11-02T13:00:00Z","Successful":false}'),
 ('access','SignInEvents',308,'dashboard-fixture','dashboard-before','app-a','{"Date":"2026-11-01","CreatedDateTime":"2026-11-01T11:59:59Z","UserId":"person-a","Successful":true}'),
 ('access','SignInEvents',309,'dashboard-fixture','dashboard-after','app-a','{"Date":"2026-11-03","CreatedDateTime":"2026-11-03T12:00:00Z","UserId":"person-a","Successful":true}');
SAVEPOINT before_correction;
UPDATE source_records SET data=data || '{"Successful":true,"ErrorCode":0,"Date":"2026-11-02"}'
 WHERE tenant_id='read-index-fixture' AND object_id='event-three';
DO $test$ BEGIN
 IF (SELECT sum(event_count) FROM source_signin_days WHERE tenant_id='read-index-fixture' AND activity_date='2026-11-01')<>2
 OR (SELECT sum(successful_count) FROM source_signin_days WHERE tenant_id='read-index-fixture' AND activity_date='2026-11-02')<>1 THEN
  RAISE EXCEPTION 'Correction did not move its contribution'; END IF;
END $test$;
ROLLBACK TO before_correction;
UPDATE source_records SET retired_at=now() WHERE tenant_id='read-index-fixture' AND object_id='event-one' AND ordinal=101;
DO $test$ BEGIN
 IF (SELECT row_id FROM source_signin_events WHERE tenant_id='read-index-fixture' AND event_id='event-one') IS DISTINCT FROM
 (SELECT row_id FROM source_records WHERE tenant_id='read-index-fixture' AND object_id='event-one' AND ordinal=100) THEN
 RAISE EXCEPTION 'Retirement did not restore retained current duplicate'; END IF;
 IF (SELECT sum(failed_count) FROM source_signin_days WHERE tenant_id='read-index-fixture' AND activity_date='2026-11-01')<>1 THEN
 RAISE EXCEPTION 'Rollback did not restore counters'; END IF;
END $test$;
UPDATE source_records SET retired_at=now() WHERE tenant_id='read-index-fixture' AND object_id='event-one';
DO $test$ BEGIN
 IF EXISTS(SELECT 1 FROM source_signin_events WHERE tenant_id='read-index-fixture' AND event_id='event-one') THEN
 RAISE EXCEPTION 'Fully retired identity remains current'; END IF;
 IF (SELECT sum(event_count) FROM source_signin_days WHERE tenant_id='read-index-fixture' AND activity_date='2026-11-01')<>2 THEN
 RAISE EXCEPTION 'Retirement changed unrelated events'; END IF;
 IF (SELECT count(*) FROM source_records WHERE tenant_id='read-index-fixture' AND object_id='event-one')<>2 THEN
 RAISE EXCEPTION 'Raw history was removed'; END IF;
END $test$;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data)
 VALUES('enterprise','Resources',106,'read-index-fixture','application-fixture','','{"DisplayName":"Fixture","AppId":"app-one"}');
DO $test$ BEGIN
 IF NOT EXISTS(SELECT 1 FROM platform_entra_applications WHERE tenant_id='read-index-fixture' AND service_principal_id='application-fixture') THEN
 RAISE EXCEPTION 'Current application absent'; END IF;
END $test$;
UPDATE source_records SET retired_at=now() WHERE tenant_id='read-index-fixture' AND object_id='application-fixture';
DO $test$ BEGIN
 IF EXISTS(SELECT 1 FROM platform_entra_applications WHERE tenant_id='read-index-fixture' AND service_principal_id='application-fixture') THEN
 RAISE EXCEPTION 'Retired application remains visible'; END IF;
END $test$;

INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES('provisioning','Fixture','Fixture','fixture','{}') ON CONFLICT(id) DO NOTHING;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,data) VALUES('provisioning','Resources',290,'read-index-fixture','app-with-mapping','{"Provisioning":{"Jobs":[{"JobId":"job-one","Schema":{"synchronizationRules":[{"objectMappings":[{"attributeMappings":[{"targetAttributeName":"login","source":{"name":"userPrincipalName"}},{"targetAttributeName":"givenName","source":{"name":"givenName"}}]}]}]}}]}}');
DO $test$ DECLARE p jsonb; BEGIN
 SELECT data INTO STRICT p FROM source_entity_current WHERE tenant_id='read-index-fixture' AND object_id='app-with-mapping';
 ASSERT p#>'{Provisioning,Jobs,0,Schema}' IS NULL,'Provisioning profile must omit full schemas';
 ASSERT jsonb_array_length(p->'UpnMappings')=1 AND p#>>'{UpnMappings,0,target_attribute}'='login','UPN impact dependency must survive schema compaction';
END $test$;
