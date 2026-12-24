-- Aggregate typed observations; no source payloads or embedded user/day_stamp arrays.
WITH publishers AS (
 SELECT lower(r.data->>'AppId') app_id,
 bool_or(r.data->>'AppOwnerOrganizationId'='f8cdef31-a31e-4b4a-93e4-5f571e91255a' OR lower(r.data->>'PublisherName') LIKE '%microsoft%') first_party
 FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id
 WHERE r.source_id='enterprise' AND r.collection='Resources' AND r.tenant_id=$1 AND d.metadata->>'collection_status'='Complete'
 GROUP BY lower(r.data->>'AppId')
), apps AS MATERIALIZED (
 SELECT DISTINCT ON(lower(r.data->>'AppId')) lower(r.data->>'AppId') app_id,r.object_id principal,r.data->>'DisplayName' name
 FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id LEFT JOIN publishers p ON p.app_id=lower(r.data->>'AppId')
 WHERE r.source_id='access' AND r.collection='Records' AND r.tenant_id=$1 AND d.metadata->>'collection_status'='Complete'
 AND nullif(btrim(r.data->>'AppId'),'') IS NOT NULL AND (NOT $4 OR NOT coalesce(p.first_party,false))
 ORDER BY lower(r.data->>'AppId'),r.object_id,r.ordinal
), people AS (
 SELECT lower(object_id) user_id,
 CASE WHEN count(DISTINCT public.profile_upn_domain(upn_key))=1 THEN min(public.profile_upn_domain(upn_key)) ELSE 'Unknown' END domain
 FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id
 WHERE $6 AND source_id='users' AND collection='Users' AND tenant_id=$1 AND d.metadata->>'collection_status'='Complete'
 GROUP BY lower(object_id)
), observations AS (
 SELECT a.app_id,activity_date,lower(user_id) user_id,event_count attempts,successful_count successes FROM source_signin_days s JOIN apps a ON a.app_id=s.app_id
 WHERE s.tenant_id=$1 AND activity_date>left($2,10) AND activity_date<left($3,10)
 UNION ALL
 SELECT a.app_id,activity_date,lower(user_id),1,CASE WHEN successful THEN 1 ELSE 0 END FROM source_signin_events s JOIN apps a ON a.app_id=s.app_id
 WHERE s.tenant_id=$1 AND activity_date IN(left($2,10),left($3,10)) AND occurred_at::timestamptz >= $2::timestamptz AND occurred_at::timestamptz < $3::timestamptz
), facts AS MATERIALIZED (
 SELECT o.*,coalesce(p.domain,'Unknown') domain FROM observations o LEFT JOIN people p ON p.user_id=o.user_id
), selected AS MATERIALIZED (
 SELECT * FROM facts WHERE $5::text IS NULL OR domain=$5
), app_counts AS (
 SELECT a.app_id,a.name,a.principal,coalesce(sum(f.successes),0) successes,coalesce(sum(f.attempts-f.successes),0) failures,
 count(DISTINCT nullif(f.user_id,'')) FILTER(WHERE f.successes>0) users
 FROM apps a LEFT JOIN selected f ON f.app_id=a.app_id WHERE $5::text IS NULL OR f.app_id IS NOT NULL GROUP BY a.app_id,a.name,a.principal
), day_counts AS (
 SELECT to_char(day_stamp AT TIME ZONE 'UTC','YYYY-MM-DD') day_stamp,
 CASE WHEN day_stamp >= $2::timestamptz AND day_stamp+interval '1 day' <= $3::timestamptz THEN 'Complete' ELSE 'Partial' END coverage,
 coalesce(sum(successes),0) successes,coalesce(sum(attempts-successes),0) failures,count(DISTINCT nullif(user_id,'')) FILTER(WHERE successes>0) users
 FROM generate_series((left($2,10)||'T00:00:00Z')::timestamptz,$3::timestamptz,interval '1 day') day_stamp
 LEFT JOIN selected f ON f.activity_date=to_char(day_stamp AT TIME ZONE 'UTC','YYYY-MM-DD') WHERE day_stamp < $3::timestamptz GROUP BY day_stamp
), domains AS (
 SELECT domain,sum(successes) successes,sum(attempts-successes) failures,count(DISTINCT nullif(user_id,'')) FILTER(WHERE successes>0) users,
 count(DISTINCT app_id) FILTER(WHERE successes>0) apps FROM facts GROUP BY domain
)
SELECT jsonb_build_object('available',true,'successful_logins',coalesce((SELECT sum(successes) FROM selected),0),
 'failed_attempts',coalesce((SELECT sum(attempts-successes) FROM selected),0),
 'active_users',(SELECT count(DISTINCT nullif(user_id,'')) FROM selected WHERE successes>0),
 'active_apps',(SELECT count(*) FROM app_counts WHERE successes>0),
 'applications',coalesce((SELECT jsonb_agg(jsonb_build_object('name',name,'app_id',app_id,'service_principal_id',principal,
 'successful_logins',successes,'failed_attempts',failures,'active_users',users) ORDER BY successes DESC,app_id) FROM app_counts),'[]'),
 'daily',coalesce((SELECT jsonb_agg(jsonb_build_object('date',day_stamp,'coverage',coverage,'successful_logins',successes,'failed_attempts',failures,'active_users',users) ORDER BY day_stamp) FROM day_counts),'[]'))
 || CASE WHEN $6 THEN jsonb_build_object('domains',coalesce((SELECT jsonb_agg(jsonb_build_object('domain',domain,'successful_logins',successes,'failed_attempts',failures,'active_users',users,'active_apps',apps) ORDER BY successes DESC,domain) FROM domains),'[]')) ELSE '{}'::jsonb END
