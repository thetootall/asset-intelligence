INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES
 ('users','Fixture','Fixture','fixture','{"tenant_id":"projection-fixture"}'),
 ('defender_endpoint','Fixture','Fixture','fixture','{"collection_status":"Complete"}')
 ON CONFLICT(id) DO UPDATE SET metadata=EXCLUDED.metadata;
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
 ('defender_endpoint','Resources',0,'projection-fixture','000-manifest','','{"Kind":"Manifest","WindowStart":"2026-11-01T00:00:00Z","WindowEnd":"2026-11-04T00:00:00Z"}'),
 ('defender_endpoint','Resources',1,'projection-fixture','day-1','','{"Kind":"Day","WindowStart":"2026-11-01T00:00:00Z","WindowEnd":"2026-11-02T00:00:00Z","Endpoint":[{"DeviceId":"device","Domain":"example.com","Connections":3,"FirstSeen":"2026-11-01T01:00:00Z","LastSeen":"2026-11-01T02:00:00Z","Unknown":{"retained":true}},{"DeviceId":"device","Domain":"example.com","Connections":4,"FirstSeen":"2026-11-01T00:30:00Z","LastSeen":"2026-11-01T03:00:00Z"}]}'),
 ('defender_endpoint','Resources',2,'projection-fixture','day-2','','{"Kind":"Day","WindowStart":"2026-11-02T00:00:00Z","WindowEnd":"2026-11-03T00:00:00Z","Endpoint":[{"DeviceId":"device","Domain":"example.com","Connections":5,"FirstSeen":"2026-11-02T01:00:00Z","LastSeen":"2026-11-02T02:00:00Z"}]}');
DO $test$ DECLARE item jsonb; BEGIN
 SELECT data INTO STRICT item FROM source_endpoint_summaries WHERE tenant_id='projection-fixture' AND active;
 ASSERT item->>'Connections'='12' AND item->>'ObservationCount'='3', 'Exact reduction across partitions';
 ASSERT item->>'FirstSeen'='2026-11-01T00:30:00Z' AND item->>'LastSeen'='2026-11-02T02:00:00Z', 'Time bounds preserved';
 ASSERT item->'Unknown'='{"retained":true}'::jsonb, 'First observation preserves unknown fields';
 ASSERT (SELECT count(*) FROM source_endpoint_contributions)=2, 'Repeated same identity is reduced within partition';
END $test$;
-- Unchanged replay cannot add to counts. Corrections replace one contribution.
UPDATE source_records SET data=data WHERE tenant_id='projection-fixture' AND object_id='day-1';
UPDATE source_records SET data=jsonb_set(data,'{Endpoint,0,Connections}','8') WHERE tenant_id='projection-fixture' AND object_id='day-2';
DO $test$ BEGIN
 ASSERT (SELECT data->>'Connections' FROM source_endpoint_summaries WHERE tenant_id='projection-fixture' AND active)='15', 'Correction is not counted twice';
END $test$;
-- A new reporting window excludes old contributions without deleting evidence.
UPDATE source_records SET data=jsonb_set(data,'{WindowStart}','"2026-11-02T00:00:00Z"') WHERE tenant_id='projection-fixture' AND object_id='000-manifest';
DO $test$ BEGIN
 ASSERT (SELECT data->>'Connections' FROM source_endpoint_summaries WHERE tenant_id='projection-fixture' AND active)='8', 'Expired window excluded';
 ASSERT (SELECT count(*) FROM source_endpoint_contributions)=2, 'Historical contributions retained';
 ASSERT (SELECT jsonb_array_length(data->'Endpoint') FROM source_records WHERE tenant_id='projection-fixture' AND object_id='day-1')=2, 'Original observations retained';
END $test$;
UPDATE source_records SET retired_at=clock_timestamp() WHERE tenant_id='projection-fixture' AND object_id='day-2';
DO $test$ BEGIN
 ASSERT NOT EXISTS(SELECT 1 FROM source_endpoint_summaries WHERE tenant_id='projection-fixture' AND active), 'Retirement updates derived index';
END $test$;
UPDATE source_records SET retired_at=NULL WHERE tenant_id='projection-fixture' AND object_id='day-2';
-- Different typed identities, including posture, must never collapse.
UPDATE source_records SET data=jsonb_set(data,'{Endpoint}',data->'Endpoint'||'[{"DeviceId":"device","Domain":"example.com","ExposureLevel":"High","Connections":1,"FirstSeen":"2026-11-02T01:00:00Z","LastSeen":"2026-11-02T02:00:00Z"}]') WHERE tenant_id='projection-fixture' AND object_id='day-2';
DO $test$ BEGIN
 ASSERT (SELECT count(*) FROM source_endpoint_summaries WHERE tenant_id='projection-fixture' AND active)=2, 'Posture identity remains separate';
END $test$;
-- A second tenant with identical endpoint identifiers is isolated by the key.
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data)
 SELECT source_id,collection,ordinal,'projection-other',object_id,parent_id,data FROM source_records WHERE tenant_id='projection-fixture';
DO $test$ BEGIN
 ASSERT (SELECT count(DISTINCT identity_key) FROM source_endpoint_summaries WHERE active)=4, 'Tenant identities isolated';
END $test$;
-- A single summary statement must remain bounded even for a large day.
CREATE FUNCTION fixture_endpoint_batch_limit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
 ASSERT (SELECT count(*) FROM endpoint_written)<=500, 'Endpoint summary write exceeded its batch';
 RETURN NULL;
END $$;
CREATE TRIGGER fixture_endpoint_batch AFTER INSERT ON source_endpoint_summaries
 REFERENCING NEW TABLE AS endpoint_written FOR EACH STATEMENT EXECUTE FUNCTION fixture_endpoint_batch_limit();
-- Large fixture: request IDs use the maintained primary index, not daily JSON.
INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data)
 SELECT 'defender_endpoint','Resources',3,'projection-fixture','day-3','',jsonb_build_object('Kind','Day','WindowStart','2026-11-03T00:00:00Z','WindowEnd','2026-11-04T00:00:00Z','Endpoint',jsonb_agg(jsonb_build_object('DeviceId','device-'||n,'Domain','example.com','Connections',1,'FirstSeen','2026-11-03T01:00:00Z','LastSeen','2026-11-03T02:00:00Z'))) FROM generate_series(1,10000) n;

-- Window-only publication must leave unaffected identities untouched, including
-- when expired identities must be deactivated and later restored.
CREATE FUNCTION fixture_endpoint_unaffected() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
 IF OLD.tenant_id='projection-fixture' AND OLD.data->>'DeviceId' LIKE 'device-%' THEN
  RAISE EXCEPTION 'Manifest rewrote an unaffected endpoint summary';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER fixture_endpoint_unaffected BEFORE UPDATE ON source_endpoint_summaries
 FOR EACH ROW EXECUTE FUNCTION fixture_endpoint_unaffected();
UPDATE source_records SET data=jsonb_set(data,'{WindowEnd}','"2026-11-05T00:00:00Z"') WHERE tenant_id='projection-fixture' AND object_id='000-manifest';
UPDATE source_records SET data=jsonb_set(data,'{WindowStart}','"2026-11-03T00:00:00Z"') WHERE tenant_id='projection-fixture' AND object_id='000-manifest';
DO $test$ BEGIN
 ASSERT (SELECT count(*) FROM source_endpoint_summaries WHERE tenant_id='projection-fixture' AND active)=10000, 'Only expired identities leave the reporting window';
 ASSERT (SELECT count(*) FROM source_endpoint_contributions WHERE row_id IN (SELECT row_id FROM source_endpoint_partitions WHERE tenant_id='projection-fixture'))=10003, 'History retained across window movement';
END $test$;
UPDATE source_records SET data=jsonb_set(data,'{WindowStart}','"2026-11-02T00:00:00Z"') WHERE tenant_id='projection-fixture' AND object_id='000-manifest';
DO $test$ BEGIN
 ASSERT (SELECT count(*) FROM source_endpoint_summaries WHERE tenant_id='projection-fixture' AND active)=10002, 'Previously excluded contributions can be restored';
END $test$;
DROP TRIGGER fixture_endpoint_unaffected ON source_endpoint_summaries;
DROP FUNCTION fixture_endpoint_unaffected();
