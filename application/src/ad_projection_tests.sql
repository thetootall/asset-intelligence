INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES('onprem_ad','AD index fixture','Fixture','fixture','{"tenant_id":"ad-fixture"}') ON CONFLICT(id) DO NOTHING;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
 ('onprem_ad','Records',901,'ad-fixture','ad-person','','{"id":"ad-person","name":"Person","attributes":{"customFlag":false,"whenChanged":"2026-11-01"},"multi_value_attributes":{"aliases":["a","b"]}}');
INSERT INTO platform_ad_records(collection,object_id,ordinal,data) VALUES
 ('Records','ad-fixture-one',99001,'{"id":"ad-fixture-one","attributes":{"customFlag":true},"members":["person"]}'),
 ('Records','ad-fixture-two',99001,'{"id":"ad-fixture-two","attributes":{"customFlag":false}}');
DO $test$ BEGIN
 IF (SELECT data->'attributes.customFlag' FROM ad_query_records WHERE storage='source' AND tenant_id='ad-fixture')<>'false'::jsonb
 OR (SELECT count(*) FROM ad_query_records WHERE storage='platform' AND ordinal=99001)<>2
 OR NOT EXISTS(SELECT 1 FROM ad_query_fields WHERE storage='source' AND tenant_id='ad-fixture' AND name='multi_value_attributes.aliases') THEN
 RAISE EXCEPTION 'AD indexing lost fields, false values or duplicate ordinals'; END IF;
END $test$;
SAVEPOINT ad_correction;
UPDATE source_records SET data=data-'attributes' WHERE source_id='onprem_ad' AND tenant_id='ad-fixture';
DO $test$ BEGIN
 IF EXISTS(SELECT 1 FROM ad_query_fields WHERE storage='source' AND tenant_id='ad-fixture' AND name='attributes.customFlag') THEN
 RAISE EXCEPTION 'Removed AD field remains in schema'; END IF;
END $test$;
UPDATE source_records SET retired_at=now() WHERE source_id='onprem_ad' AND tenant_id='ad-fixture';
DO $test$ BEGIN
 IF EXISTS(SELECT 1 FROM ad_query_records WHERE storage='source' AND tenant_id='ad-fixture') OR EXISTS(SELECT 1 FROM ad_query_fields WHERE storage='source' AND tenant_id='ad-fixture') THEN
 RAISE EXCEPTION 'Retired AD evidence remains indexed'; END IF;
END $test$;
ROLLBACK TO ad_correction;
