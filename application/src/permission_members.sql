WITH configured AS MATERIALIZED (
 SELECT role,object_id, directory_id FROM jsonb_to_recordset($1) AS g(role text,object_id text,directory_id text) WHERE object_id IS NOT NULL
), edges AS MATERIALIZED (
 SELECT m.tenant_id,lower(coalesce(nullif(m.data->>'Id',''),m.data->>'MemberId')) object_id,min(m.row_id) row_id,max(CASE g.role WHEN 'admin' THEN 3 WHEN 'editor' THEN 2 ELSE 1 END) rank
 FROM configured g JOIN source_entity_current m ON m.source_id='groups' AND m.collection='Members' AND m.tenant_id=g.directory_id AND m.parent_id=g.object_id
 WHERE lower(coalesce(m.data->>'MemberType','')) IN ('','user','#microsoft.graph.user')
 AND coalesce(nullif(m.data->>'Id',''),nullif(m.data->>'MemberId','')) IS NOT NULL
 GROUP BY m.tenant_id,lower(coalesce(nullif(m.data->>'Id',''),m.data->>'MemberId'))
), people AS (
 SELECT e.tenant_id,e.object_id,coalesce(nullif(u.data->>'DisplayName',''),nullif(m.data->>'DisplayName',''),e.object_id) name,
 coalesce(nullif(u.data->>'UserPrincipalName',''),nullif(m.data->>'UserPrincipalName',''),nullif(u.data->>'Mail',''),m.data->>'Mail','') upn,
 CASE e.rank WHEN 3 THEN 'Administrator' WHEN 2 THEN 'Editor' ELSE 'Viewer' END role
 FROM edges e JOIN source_entity_profiles m ON m.row_id=e.row_id
 LEFT JOIN source_entity_current u ON u.source_id='users' AND u.collection='Users' AND u.tenant_id=e.tenant_id AND u.object_id=e.object_id
), marked AS (
 SELECT *,EXISTS(SELECT 1 FROM permission_policies p WHERE p.subject_type='user' AND p.subject=lower(people.upn) AND jsonb_array_length(p.permissions)>0) custom FROM people
), grid AS (
 SELECT *,jsonb_build_object('name',name,'upn',upn,'role',role,'custom',custom) fields FROM marked
)
