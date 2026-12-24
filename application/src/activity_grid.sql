WITH observations AS (
 SELECT user_id,max(display_name) AS display_name,max(upn) AS upn,sum(sign_in_count) AS sign_in_count,
 sum(successful_sign_in_count) AS successful_sign_in_count,count(DISTINCT activity_date) AS recorded_days,
 count(DISTINCT app_id) AS application_count,max(last_sign_in_at) AS last_sign_in_at
 FROM source_user_activity WHERE $5 AND $2 AND tenant_id=$1 AND retired_at IS NULL AND activity_date>=left($3,10) AND activity_date<=left($4,10) GROUP BY user_id
 UNION ALL
 SELECT user_id,max(display_name),max(upn),NULL::numeric,NULL::numeric,count(DISTINCT (app_id,activity_date)),count(DISTINCT app_id),max(last_sign_in_at)
 FROM source_activity_observers WHERE $5 AND NOT $2 AND tenant_id=$1 AND user_id<>'' GROUP BY user_id
), people AS (
 SELECT o.*,coalesce(nullif(u.data->>'DisplayName',''),nullif(o.display_name,''),o.user_id) AS name,
 coalesce(nullif(u.data->>'UserPrincipalName',''),o.upn,'') AS user_principal_name,
 coalesce(u.data->>'Mail','') AS mail,coalesce(u.data->>'Department','') AS department,
 coalesce(u.data->>'WorkdayBusinessLineCodeName','') AS business_unit
 FROM observations o LEFT JOIN source_entity_current u ON u.source_id='users' AND u.collection='Users' AND u.tenant_id=$1 AND u.object_id=o.user_id
), grid AS (
 SELECT *,jsonb_build_object('id',user_id,'name',name,'department',department,'evidence','Activity observed',
 'signins',coalesce(sign_in_count,recorded_days),'successful',successful_sign_in_count,'days',recorded_days,'last',last_sign_in_at) AS fields,
 concat_ws(' ',user_id,name,user_principal_name,mail,department,business_unit) AS search FROM people
)
