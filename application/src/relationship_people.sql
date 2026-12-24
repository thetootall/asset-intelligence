WITH assignment_rows AS MATERIALIZED (
 SELECT row_id,data FROM source_entity_current WHERE $2='application' AND source_id='assignments' AND collection='Records' AND tenant_id=$1 AND parent_id=$3
), resources AS (
 SELECT 'AadGroup' kind,$3 id WHERE $2='group'
 UNION SELECT 'AadGroup',lower(coalesce(nullif(data->>'GroupObjectId',''),data->>'PrincipalId')) FROM assignment_rows
 WHERE lower(data->>'PrincipalType')='group' OR coalesce(data->>'GroupObjectId','')<>''
 UNION SELECT r->>'ResourceOriginSystem',lower(r->>'ResourceOriginId') FROM source_entity_current p
 CROSS JOIN LATERAL jsonb_array_elements(coalesce(p.data->'ResourceRoles','[]')) r
 WHERE $2='package' AND p.source_id='packages' AND p.collection='Packages' AND p.tenant_id=$1 AND p.object_id=$3
), edges AS MATERIALIZED (
 SELECT lower(data->>'PrincipalId') user_id,row_id,true direct,'' group_id FROM assignment_rows
 WHERE lower(data->>'PrincipalType')='user' AND coalesce(data->>'GroupObjectId','')='' AND coalesce(data->>'PrincipalId','')<>''
 UNION ALL
 SELECT lower(coalesce(nullif(m.data->>'Id',''),m.data->>'MemberId')),m.row_id,false,CASE WHEN r.kind='AadGroup' THEN r.id ELSE '' END
 FROM resources r JOIN source_entity_current m ON m.tenant_id=$1 AND m.parent_id=r.id AND m.collection='Members'
 AND m.source_id=CASE WHEN r.kind='AadGroup' AND EXISTS(SELECT 1 FROM source_entity_current g WHERE g.source_id='groups' AND g.collection='Resources' AND g.tenant_id=$1 AND g.object_id=r.id) THEN 'groups' ELSE 'governance' END
 WHERE r.kind IN ('AadGroup','AadApplication') AND lower(coalesce(m.data->>'MemberType','')) IN ('','user','#microsoft.graph.user') AND coalesce(nullif(m.data->>'Id',''),nullif(m.data->>'MemberId','')) IS NOT NULL
 UNION ALL
 SELECT object_id,row_id,false,'' FROM source_entity_current WHERE $2='business-unit' AND source_id='users' AND collection='Users' AND tenant_id=$1
 AND (lower(data->>'WorkdayBusinessLineCode')=lower($3) OR lower(data->>'WorkdayBusinessLineCodeName')=lower($3))
), memberships AS (
 SELECT user_id,min(row_id) sample_row,bool_or(direct) direct_assignment,bool_or(group_id<>'') group_member FROM edges GROUP BY user_id
), access_meta AS (SELECT metadata FROM source_documents WHERE id='access' AND metadata->>'collection_status'='Complete' AND metadata->>'collection_contract_version'='2'),
application AS (SELECT lower(data->>'AppId') app_id FROM source_entity_current WHERE $2='application' AND source_id='enterprise' AND collection='Resources' AND tenant_id=$1 AND object_id=$3),
observations AS (
 SELECT a.user_id,max(a.display_name) display_name,max(a.upn) upn,sum(a.sign_in_count) sign_in_count,sum(a.successful_sign_in_count) successful_sign_in_count,
 count(DISTINCT a.activity_date) recorded_days,max(a.last_sign_in_at) last_sign_in_at
 FROM source_user_activity a,access_meta d WHERE $2='application' AND a.tenant_id=$1 AND a.app_id IN (SELECT app_id FROM application)
 AND d.metadata->>'UserActivityAvailable'='true' AND a.retired_at IS NULL AND a.activity_date>=left(d.metadata->>'ThirtyDayWindowStartUtc',10) AND a.activity_date<=left(d.metadata->>'ThirtyDayWindowEndUtc',10) GROUP BY a.user_id
 UNION ALL SELECT a.user_id,max(a.display_name),max(a.upn),NULL,NULL,count(DISTINCT (a.app_id,a.activity_date)),max(a.last_sign_in_at)
 FROM source_activity_observers a,access_meta d WHERE $2='application' AND a.tenant_id=$1 AND a.app_id IN (SELECT app_id FROM application) AND a.user_id<>'' AND coalesce(d.metadata->>'UserActivityAvailable','')<>'true' GROUP BY a.user_id
), identities AS (
 SELECT coalesce(m.user_id,o.user_id) user_id,m.sample_row,coalesce(m.direct_assignment,false) direct_assignment,coalesce(m.group_member,false) group_member,m.user_id IS NOT NULL assigned,
 o.user_id IS NOT NULL activity_observed,o.sign_in_count,o.successful_sign_in_count,o.recorded_days,o.last_sign_in_at,o.display_name activity_name,o.upn activity_upn
 FROM memberships m FULL OUTER JOIN observations o ON m.user_id=o.user_id
), people AS (
 SELECT i.*,coalesce(nullif(u.data->>'DisplayName',''),nullif(r.data->>'DisplayName',''),nullif(r.data->>'MemberDisplayName',''),nullif(r.data->>'PrincipalDisplayName',''),nullif(i.activity_name,''),i.user_id) name,
 coalesce(nullif(u.data->>'UserPrincipalName',''),nullif(r.data->>'UserPrincipalName',''),i.activity_upn,'') upn,
 coalesce(u.data->>'Mail',r.data->>'Mail','') mail,coalesce(u.data->>'Department',r.data->>'Department','') department,
 coalesce(u.data->>'WorkdayBusinessLineCodeName',r.data->>'WorkdayBusinessLineCodeName','') business_unit,
 coalesce(u.data->>'WorkdayBusinessLineCode',r.data->>'WorkdayBusinessLineCode','') business_unit_code
 FROM identities i LEFT JOIN source_entity_current u ON u.source_id='users' AND u.collection='Users' AND u.tenant_id=$1 AND u.object_id=i.user_id
 LEFT JOIN source_entity_profiles r ON r.row_id=i.sample_row
), grid AS (
 SELECT *,jsonb_build_object('id',user_id,'name',name,'upn',upn,'department',department,'evidence',concat_ws(', ',CASE WHEN direct_assignment THEN 'Direct assignment' END,CASE WHEN group_member THEN 'Group membership' END,CASE WHEN activity_observed THEN 'Activity observed' END),
 'signins',coalesce(sign_in_count,recorded_days),'successful',successful_sign_in_count,'days',recorded_days,'last',last_sign_in_at) fields,
 concat_ws(' ',user_id,name,upn,mail,department,business_unit) search FROM people
)
