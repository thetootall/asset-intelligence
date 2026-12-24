-- Directory GUIDs normalize to lower case. App-role assignment IDs are opaque.
-- Repair only the index from retained evidence; do not replace source payloads.
UPDATE source_records r
SET object_id = coalesce(nullif(btrim(r.data->>'AppRoleAssignmentId'), ''),
                         nullif(btrim(r.data->>'Id'), ''), '')
FROM source_documents d
WHERE r.source_id = d.id AND d.kind = 'assignments' AND r.collection = 'Records';
