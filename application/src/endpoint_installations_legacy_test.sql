WITH installation_rows AS MATERIALIZED (
 SELECT r.data || jsonb_build_object('id',r.data->>'release_id','installation_id',r.data->>'id','device_id',l.endpoint_id,'device_name',e.data->>'DisplayName') AS data
 FROM source_entity_current r JOIN linked l ON l.source_id=r.source_id AND l.object_id=r.parent_id AND l.tenant_id=r.tenant_id JOIN entra e ON e.object_id=l.endpoint_id
 WHERE r.collection='SoftwareInstallations'
 UNION ALL
 SELECT s.data||jsonb_build_object('device_id',l.endpoint_id,'device_name',e.data->>'DisplayName') AS data
 FROM linked l JOIN entra e ON e.object_id=l.endpoint_id JOIN source_legacy_software s ON s.row_id=l.row_id
 WHERE NOT EXISTS(SELECT 1 FROM source_collections c WHERE c.source_id=l.source_id AND c.name='SoftwareInstallations')
), installations AS MATERIALIZED (
 SELECT DISTINCT ON(data->>'installation_id') data FROM installation_rows ORDER BY data->>'installation_id',data::text
) SELECT data FROM installations