WITH portfolio AS (
 SELECT id,source,management,version FROM assets
 WHERE lower(source->>'tenant') IN (lower($1),lower($13))
), people AS (
 SELECT DISTINCT ON (lower(r.object_id)) r.object_id AS id,r.data->>'DisplayName' AS name,
 coalesce(nullif(r.data->>'UserPrincipalName',''),r.data->>'Mail') AS email,r.data
 FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id
 WHERE r.source_id='users' AND r.collection='Users' AND lower(r.tenant_id)=lower($1)
 AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'collection_contract_version'='2'
 ORDER BY lower(r.object_id),r.ordinal DESC
), cost_candidates AS (
 SELECT coalesce(nullif(data->>'WorkdayCostCenterCode',''),nullif(data#>>'{EmployeeOrgData,CostCenter}',''),nullif(data->>'WorkdayCostCenterCodeName','')) AS code,
 data->>'WorkdayCostCenterCodeName' AS name,0 AS priority FROM people
 UNION ALL SELECT source#>>'{source_fields,CostCenter}',source#>>'{source_fields,CostCenter}',1 FROM portfolio
), centers AS (
 SELECT DISTINCT ON (lower(trim(code))) trim(code) AS id,coalesce(nullif(trim(name),''),trim(code)) AS name
 FROM cost_candidates WHERE nullif(trim(code),'') IS NOT NULL AND lower(trim(code))<>'null'
 ORDER BY lower(trim(code)),priority,name
), identities AS (
 SELECT 'Person' AS kind,id,coalesce(nullif(name,''),email,id) AS name,email,
 ARRAY[name,email,data->>'Mail'] AS labels FROM people
 UNION ALL SELECT 'Cost center',id,name,NULL,ARRAY[id,name] FROM centers
), roles AS (
 SELECT p.*,role,field,
 management ? (field||'_ids') OR (role='Technical' AND management ? 'technical_cost_center_ids') AS reviewed_list,
 management->>(field||'_id') AS legacy_id,
 CASE WHEN management->>(field||'_id')='' THEN '' ELSE coalesce(nullif(management->>field,''),source->>field,'') END AS label
 FROM portfolio p CROSS JOIN (VALUES ('Business','business_owner'),('Technical','technical_owner')) r(role,field)
), entries AS (
 SELECT r.*,entry.kind AS selected_kind,entry.ref,entry.by_id
 FROM roles r LEFT JOIN LATERAL (
   SELECT 'Person' AS kind,value AS ref,true AS by_id
   FROM jsonb_array_elements_text(CASE WHEN reviewed_list THEN coalesce(management->(field||'_ids'),
     CASE WHEN nullif(legacy_id,'') IS NOT NULL THEN jsonb_build_array(legacy_id) ELSE '[]'::jsonb END) ELSE '[]'::jsonb END)
   UNION ALL
   SELECT 'Cost center',value,true FROM jsonb_array_elements_text(
     CASE WHEN role='Technical' AND reviewed_list THEN coalesce(management->'technical_cost_center_ids','[]'::jsonb) ELSE '[]'::jsonb END)
   UNION ALL
   SELECT 'Person',legacy_id,true WHERE NOT reviewed_list AND nullif(legacy_id,'') IS NOT NULL
   UNION ALL
   SELECT NULL,min(trim(value)),false FROM regexp_split_to_table(label,E'[;\r\n]+') value
     WHERE NOT reviewed_list AND nullif(legacy_id,'') IS NULL AND trim(value)<>'' AND lower(trim(value))<>'null'
     GROUP BY lower(trim(value))
 ) entry ON true
), resolved AS (
 SELECT e.*,matched.n,matched.record,
 CASE WHEN ref IS NULL THEN 'Unassigned' WHEN by_id THEN selected_kind
      WHEN matched.n=1 THEN matched.record->>'kind' ELSE 'Unresolved' END AS owner_type
 FROM entries e LEFT JOIN LATERAL (
   SELECT count(*) AS n,CASE WHEN count(*)=1 THEN jsonb_agg(to_jsonb(i))->0 END AS record
   FROM identities i WHERE
     (by_id AND i.kind=selected_kind AND lower(i.id)=lower(ref)) OR
     (NOT by_id AND (i.kind='Person' OR role='Technical') AND
       EXISTS(SELECT 1 FROM unnest(i.labels) l WHERE nullif(l,'') IS NOT NULL AND lower(l)=lower(ref)))
 ) matched ON true
), mixes AS (
 SELECT id,role,CASE WHEN bool_or(owner_type='Person') AND bool_or(owner_type='Cost center') THEN 'Both'
   WHEN bool_or(owner_type='Unresolved') THEN 'Unresolved'
   WHEN bool_or(owner_type='Person') THEN 'Person'
   WHEN bool_or(owner_type='Cost center') THEN 'Cost center' ELSE 'Unassigned' END AS ownership_type
 FROM resolved GROUP BY id,role
)
SELECT r.id||':'||r.role||':'||coalesce(r.selected_kind,'label')||':'||coalesce(r.ref,'') AS stable_key,
 jsonb_build_object(
 'application',coalesce(nullif(r.management->>'name',''),r.source->>'name'),
 'business_unit',coalesce(r.management->>'business_unit',r.source->>'business_unit'),
 'ownership_role',r.role,'owner_type',r.owner_type,'ownership_type',m.ownership_type,
 'owner_name',coalesce(r.record->>'name',r.ref),'owner_email',r.record->>'email',
 'owner_id',CASE WHEN r.owner_type='Person' THEN coalesce(r.record->>'id',CASE WHEN r.by_id THEN r.ref END) END,
 'cost_center_code',CASE WHEN r.owner_type='Cost center' THEN coalesce(r.record->>'id',r.ref) END,
 'cost_center_name',CASE WHEN r.owner_type='Cost center' THEN r.record->>'name' END,
 'resolution',CASE WHEN r.ref IS NULL THEN 'Unassigned' WHEN r.n=1 THEN 'Connected' WHEN r.n>1 THEN 'Ambiguous' WHEN r.by_id THEN 'Missing catalog record' ELSE 'Unresolved' END,
 'basis',CASE WHEN r.ref IS NULL THEN 'No owner recorded' WHEN r.by_id THEN 'Reviewed catalog identity' ELSE 'Inventory or legacy owner label; exact match only' END,
 'lifecycle',coalesce(nullif(r.management->>'lifecycle',''),'Unknown'),
 'owner_attestation',coalesce(nullif(r.management->>'owner_attestation',''),'Unverified'),
 'annual_cost',r.source->'annual_cost','currency',r.source->'currency',
 'asset_id',r.id,'asset_version',r.version,'workspace',$13
 ) AS data FROM resolved r JOIN mixes m ON m.id=r.id AND m.role=r.role
