people AS MATERIALIZED (
 SELECT workspace,object_id AS id,data,collected_at,lower(trim(data->>'UserPrincipalName')) AS upn_key,lower(trim(data->>'Mail')) AS mail_key,regexp_replace(lower(data->>'DisplayName'),'[^a-z0-9]','','g') AS name_key FROM evidence WHERE source_id='users' AND collection='Users'
), report_people AS MATERIALIZED (
 __REPORT_PEOPLE__
), login_evidence AS NOT MATERIALIZED (
 __LOGIN_SQL__
), applications AS (
 SELECT workspace,object_id AS id,data,collected_at FROM evidence WHERE source_id='enterprise' AND collection='Resources'
), entitlements AS (
 SELECT DISTINCT a.workspace,lower(a.data->>'PrincipalId') AS user_id,lower(a.data->>'ServicePrincipalId') AS app_id,'Direct assignment'::text AS basis
 FROM evidence a JOIN report_people u ON u.workspace=a.workspace AND lower(u.id)=lower(a.data->>'PrincipalId') WHERE a.source_id='assignments' AND a.collection='Records' AND lower(a.data->>'PrincipalType')='user'
 UNION
 SELECT DISTINCT a.workspace,lower(m.object_id),lower(a.data->>'ServicePrincipalId'),'Group assignment'
 FROM evidence a JOIN evidence m ON m.workspace=a.workspace AND m.source_id='groups' AND m.collection='Members'
 AND lower(m.parent_id)=lower(coalesce(nullif(a.data->>'GroupObjectId',''),a.data->>'PrincipalId'))
 JOIN report_people u ON u.workspace=m.workspace AND lower(u.id)=lower(m.object_id)
 WHERE a.source_id='assignments' AND a.collection='Records' AND (lower(a.data->>'PrincipalType')='group' OR nullif(a.data->>'GroupObjectId','') IS NOT NULL)
), observed AS (
 SELECT workspace,lower(user_id) AS user_id,app_id AS client_id,
 sum(successful_count)::bigint AS logins,max(last_success) AS last_login
 FROM login_evidence WHERE successful_count>0
 AND activity_date>=$2 AND activity_date<=$3 GROUP BY workspace,lower(user_id),app_id
), relationships AS (
 SELECT workspace,user_id,app_id,basis FROM entitlements
 UNION
 SELECT o.workspace,o.user_id,a.id,'Observed successful login' FROM observed o JOIN applications a
 ON a.workspace=o.workspace AND a.data->>'AppId'=o.client_id
), user_apps AS (
 SELECT r.workspace,r.user_id,r.app_id,string_agg(DISTINCT r.basis,'; ' ORDER BY r.basis) AS basis,
 bool_or(r.basis IN ('Direct assignment','Group assignment')) AS assigned,
 max(o.logins) AS observed_logins,max(o.last_login) AS last_login
 FROM relationships r LEFT JOIN applications a ON a.workspace=r.workspace AND a.id=r.app_id
 LEFT JOIN observed o ON o.workspace=r.workspace AND o.user_id=r.user_id AND o.client_id=a.data->>'AppId'
 GROUP BY r.workspace,r.user_id,r.app_id
), source_health AS MATERIALIZED (
 SELECT workspace,jsonb_object_agg(source_id,collected_at) AS collected,
 (bool_or(source_id='assignments') AND bool_and(CASE WHEN source_id='assignments' THEN coalesce(source_meta->>'FailedApplicationQueryCount','0')='0' ELSE true END)) AS has_assignments,
 (bool_or(source_id='groups') AND bool_and(CASE WHEN source_id='groups' THEN coalesce(source_meta->>'FailedGroupQueryCount','0')='0' AND nullif(member_note,'') IS NULL ELSE true END)) AS has_groups,
 bool_or(source_id='access') AS has_access,bool_or(source_id='m365') AS has_m365,
 bool_or(source_id='provisioning') AS has_provisioning,bool_or(source_id='enterprise') AS has_enterprise
 FROM accepted_health GROUP BY workspace
), app_summary AS (
 SELECT x.workspace,x.user_id,count(*) AS app_count,
 jsonb_agg(jsonb_build_object('name',a.data->>'DisplayName','service_principal_id',x.app_id,'app_id',a.data->>'AppId','basis',x.basis) ORDER BY x.app_id) AS apps
 FROM user_apps x LEFT JOIN applications a ON a.workspace=x.workspace AND a.id=x.app_id GROUP BY x.workspace,x.user_id
)
