INSERT INTO collection.runs(id,actor,sources,status,completed_at) VALUES('dddddddd-dddd-4ddd-8ddd-dddddddddddd','Compact-index fixture','["users","entra_soa"]','Succeeded',now());
INSERT INTO collection.changes(run_id,source_id,object_id,change_type,before_data,after_data) VALUES
 ('dddddddd-dddd-4ddd-8ddd-dddddddddddd','users','person-a','Added',NULL,'{"Id":"person-a"}'),
 ('dddddddd-dddd-4ddd-8ddd-dddddddddddd','entra_soa','entra_soa','Changed','{"Records":[{"Id":"person-a","IsCloudManaged":false}]}','{"Records":[{"Id":"person-a","IsCloudManaged":true},{"Id":"person-b","IsCloudManaged":true}]}');
DO $test$ BEGIN
 IF (SELECT sum(count) FROM collection.change_counts WHERE run_id='dddddddd-dddd-4ddd-8ddd-dddddddddddd')<>3
 OR (SELECT records FROM collection.change_bundles WHERE run_id='dddddddd-dddd-4ddd-8ddd-dddddddddddd')<>2 THEN
 RAISE EXCEPTION 'Object-level changes or legacy bundle progress miscounted'; END IF;
END $test$;
SAVEPOINT change_correction;
UPDATE collection.changes SET after_data='{"Records":[{"Id":"person-a","IsCloudManaged":true}]}' WHERE run_id='dddddddd-dddd-4ddd-8ddd-dddddddddddd' AND source_id='entra_soa';
DO $test$ BEGIN
 IF (SELECT sum(count) FROM collection.change_counts WHERE run_id='dddddddd-dddd-4ddd-8ddd-dddddddddddd')<>2 THEN
 RAISE EXCEPTION 'Corrected change counts include old contributions'; END IF;
END $test$;
ROLLBACK TO change_correction;
