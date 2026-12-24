INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES
 ('users','Fixture','Fixture','fixture','{}'),
 ('shadow_ai','Fixture','Fixture','fixture','{}'),
 ('defender_cloud_apps','Fixture','Fixture','fixture','{"collection_status":"Complete"}')
 ON CONFLICT(id) DO UPDATE SET metadata=EXCLUDED.metadata;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
 ('users','Users',900,'shadow-index-fixture','10000000-0000-0000-0000-000000000001','','{"Id":"10000000-0000-0000-0000-000000000001","UserPrincipalName":"Person@example.invalid"}'),
 ('defender_cloud_apps','Resources',901,'shadow-index-fixture','000-manifest','','{"Kind":"Manifest","Source":"defender_cloud_apps"}'),
 ('defender_cloud_apps','Resources',902,'shadow-index-fixture','app-one','','{"Kind":"App","Selected":true,"App":{"id":"one","displayName":"One","Users":[{"userIdentifier":" Person@example.invalid ","unused":"wide payload"},{"userIdentifier":"Person@example.invalid"},{"userIdentifier":"other@example.invalid"}]}}'),
 ('defender_cloud_apps','Resources',903,'shadow-index-fixture','app-two','','{"Kind":"App","Selected":false,"App":{"id":"two","Users":[{"userIdentifier":"other@example.invalid"}]}}'),
 ('shadow_ai','Resources',904,'shadow-index-legacy','shadow_ai','','{"Id":"shadow_ai","Apps":[{"id":"legacy","Users":[{"userIdentifier":"legacy@example.invalid"}]}]}');
DO $test$ BEGIN
 ASSERT (SELECT count(*) FROM source_shadow_people p JOIN source_shadow_apps a USING(row_id,slot,role) WHERE a.tenant_id='shadow-index-fixture' AND a.selected)=2,'Distinct accepted discovery identities';
 ASSERT NOT EXISTS(SELECT 1 FROM source_shadow_apps WHERE data ? 'Users'),'Catalog excludes user arrays';
 ASSERT NOT EXISTS(SELECT 1 FROM source_entity_current WHERE source_id='defender_cloud_apps' AND data->'App' ? 'Users'),'Manifest index excludes user arrays';
 ASSERT NOT EXISTS(SELECT 1 FROM source_entity_current WHERE source_id='shadow_ai' AND data ?| ARRAY['Apps','Catalog','Endpoint']),'Legacy profile excludes bundles';
END $test$;
SAVEPOINT shadow_correction;
UPDATE source_records SET data=jsonb_set(data,'{App,Users}','[{"userIdentifier":"changed@example.invalid"}]') WHERE tenant_id='shadow-index-fixture' AND object_id='app-one';
DO $test$ BEGIN
 ASSERT (SELECT count(*) FROM source_shadow_people p JOIN source_shadow_apps a USING(row_id,slot,role) WHERE a.tenant_id='shadow-index-fixture' AND a.selected)=1,'Correction removes stale derived identities';
END $test$;
UPDATE source_records SET retired_at=now() WHERE tenant_id='shadow-index-fixture' AND object_id='app-one';
DO $test$ BEGIN
 ASSERT NOT EXISTS(SELECT 1 FROM source_shadow_apps a JOIN source_entity_current r USING(row_id) WHERE a.tenant_id='shadow-index-fixture' AND a.selected),'Retired discovery app excluded';
 ASSERT EXISTS(SELECT 1 FROM source_records WHERE tenant_id='shadow-index-fixture' AND object_id='app-one' AND data->'App' ? 'Users'),'Retained evidence preserved';
END $test$;
ROLLBACK TO shadow_correction;
