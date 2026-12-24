-- Current accepted users joined to tenant-local retained collector observations.
-- Never infer authority from onPremisesSyncEnabled or mailbox presence.
WITH people AS (
 SELECT DISTINCT ON (r.object_id) r.object_id,r.data
 FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id
 WHERE r.source_id='users' AND r.collection='Users' AND r.tenant_id=$1
   AND d.metadata->>'collection_status'='Complete'
 ORDER BY r.object_id,r.ordinal DESC
), observations AS (
 SELECT c.id,b.data->>'ObservedAt' AS observed_at,
   CASE WHEN c.last_error IS NOT NULL THEN 'Failed — retained evidence'
        WHEN b.data IS NULL THEN 'Not collected'
        WHEN (b.data->>'ObservedAt')::timestamptz <= now()-c.freshness_hours*interval '1 hour' THEN 'Stale'
        ELSE 'Collected' END AS status,
   record.data AS record
 FROM source_connections c
 LEFT JOIN source_entity_current b ON b.source_id=c.id AND b.collection='Resources'
   AND b.object_id=c.id AND b.tenant_id=$1
 LEFT JOIN source_authority_records record ON record.row_id=b.row_id
 WHERE c.id IN ('entra_soa','exchange_soa')
)
SELECT p.data || jsonb_build_object(
 'name',p.data->>'DisplayName','userprincipalname',p.data->>'UserPrincipalName',
 'costcenter',coalesce(nullif(p.data->>'WorkdayCostCenterCode',''),nullif(p.data->>'WorkdayCostCenterCodeName',''),nullif(p.data#>>'{EmployeeOrgData,CostCenter}','')),
 'costcenter_name',p.data->>'WorkdayCostCenterCodeName',
 'iscloudmanaged',CASE WHEN e.record IS NOT NULL THEN e.record->'IsCloudManaged'
   WHEN jsonb_typeof(p.data->'IsCloudManaged')='boolean' THEN p.data->'IsCloudManaged'
   WHEN jsonb_typeof(p.data#>'{OnPremisesSyncBehavior,IsCloudManaged}')='boolean' THEN p.data#>'{OnPremisesSyncBehavior,IsCloudManaged}' ELSE NULL END,
 'IsCloudManaged',CASE WHEN e.record IS NOT NULL THEN e.record->'IsCloudManaged'
   WHEN jsonb_typeof(p.data->'IsCloudManaged')='boolean' THEN p.data->'IsCloudManaged'
   WHEN jsonb_typeof(p.data#>'{OnPremisesSyncBehavior,IsCloudManaged}')='boolean' THEN p.data#>'{OnPremisesSyncBehavior,IsCloudManaged}' ELSE NULL END,
 'isexchangecloudmanaged',x.record->'IsExchangeCloudManaged',
 'entra_observed_at',e.observed_at,'exchange_observed_at',x.observed_at,
 'entra_status',coalesce(e.status,(SELECT status FROM observations WHERE id='entra_soa' LIMIT 1),'Not collected'),
 'exchange_status',coalesce(x.status,(SELECT status FROM observations WHERE id='exchange_soa' LIMIT 1),'Not collected'),
 'user_id',p.object_id) AS data,p.object_id AS stable_key
FROM people p
LEFT JOIN observations e ON e.id='entra_soa' AND e.record->>'Kind'='user' AND e.record->>'Id'=p.object_id
LEFT JOIN observations x ON x.id='exchange_soa' AND x.record->>'Kind'='user' AND x.record->>'Id'=p.object_id
