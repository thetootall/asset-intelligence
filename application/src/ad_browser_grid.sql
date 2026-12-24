WITH base AS (
 SELECT * FROM ad_browser_records a WHERE storage=$1 AND tenant_id=$2
 AND ($4::jsonb->>'id' IS NULL OR object_id=$4->>'id')
 AND ($4::jsonb->>'dn_lookup' IS NULL OR lower(data->>'dn')=lower($4->>'dn_lookup'))
), matched AS (
 SELECT a.*,public.ad_cloud_match(a.data,coalesce(c.rows,'[]'),EXISTS(SELECT 1 FROM source_documents WHERE id=CASE WHEN a.data->>'kind'='user' THEN 'users' ELSE 'groups' END AND lower(metadata->>'tenant_id')=$3)) AS cloud_match
 FROM base a LEFT JOIN LATERAL (
 SELECT jsonb_agg(c.data ORDER BY row_id) rows FROM ad_cloud_identities c WHERE c.tenant_id=$3 AND c.source_id=CASE WHEN a.data->>'kind'='user' THEN 'users' WHEN a.data->>'kind'='group' THEN 'groups' ELSE '' END AND c.object_id IN (
  SELECT object_id FROM ad_cloud_identities WHERE tenant_id=$3 AND source_id=CASE WHEN a.data->>'kind'='user' THEN 'users' WHEN a.data->>'kind'='group' THEN 'groups' ELSE '' END AND object_id=lower(a.data->>'entra_object_id')
  UNION SELECT object_id FROM ad_cloud_identities WHERE tenant_id=$3 AND source_id=CASE WHEN a.data->>'kind'='user' THEN 'users' WHEN a.data->>'kind'='group' THEN 'groups' ELSE '' END AND sid<>'' AND sid=lower(btrim(a.data->>'sid'))
  UNION SELECT object_id FROM ad_cloud_identities WHERE tenant_id=$3 AND source_id=CASE WHEN a.data->>'kind'='user' THEN 'users' WHEN a.data->>'kind'='group' THEN 'groups' ELSE '' END AND anchor<>'' AND anchor=btrim(a.data->>'source_anchor')
  UNION SELECT object_id FROM ad_cloud_identities WHERE tenant_id=$3 AND source_id=CASE WHEN a.data->>'kind'='user' THEN 'users' WHEN a.data->>'kind'='group' THEN 'groups' ELSE '' END AND upn<>'' AND upn=lower(btrim(a.data->>'upn'))
 )) c ON true
), observed AS (
 SELECT a.*,s.profile AS supplement,public.ad_observed_stage(a.cloud_match,s.profile,i.data,e.data,ir.data->>'ObservedAt',er.data->>'ObservedAt') stage
 FROM matched a
 LEFT JOIN ad_query_records s ON s.storage=$1 AND s.tenant_id=$2 AND s.collection='CloudEvidence' AND s.object_id=(a.data->>'kind')||':'||(a.cloud_match->>'entra_object_id')
 LEFT JOIN source_entity_current ir ON ir.source_id='entra_soa' AND ir.collection='Resources' AND ir.tenant_id=$3 AND ir.object_id='entra_soa'
 LEFT JOIN source_authority_records i ON i.row_id=ir.row_id AND i.object_id=a.cloud_match->>'entra_object_id' AND i.kind=a.data->>'kind'
 LEFT JOIN source_entity_current er ON er.source_id='exchange_soa' AND er.collection='Resources' AND er.tenant_id=$3 AND er.object_id='exchange_soa'
 LEFT JOIN source_authority_records e ON e.row_id=er.row_id AND e.object_id=a.cloud_match->>'entra_object_id' AND e.kind='user' AND a.data->>'kind'='user'
), grid AS (
 SELECT *,data->>'name' AS name,data->>'kind' AS kind,coalesce(nullif(data->>'upn',''),data->>'sam_account_name','') AS upn,public.ad_bool(data->'enabled') AS enabled,CASE cloud_match->>'status' WHEN 'matched' THEN 'Matched by ID / SID / anchor' WHEN 'upn_match' THEN 'UPN match only' WHEN 'unmatched' THEN 'No match in collected data' WHEN 'ambiguous' THEN 'Ambiguous' WHEN 'conflict' THEN 'Conflicting attributes' WHEN 'not_loaded' THEN 'Entra source unavailable' WHEN 'not_applicable' THEN '—' ELSE cloud_match->>'status' END AS match
 FROM observed
), filtered AS (
 SELECT * FROM grid WHERE
 (coalesce($4->>'kind','')='' OR kind=$4->>'kind') AND
 (coalesce($4->>'service','')='' OR data#>>'{service_account,status}'=$4->>'service') AND
 (coalesce($4->>'matched','')='' OR cloud_match->>'status'=$4->>'matched') AND
 (coalesce($4->>'stage','')='' OR stage=$4->>'stage') AND
 (coalesce($4->>'dn','')='' OR CASE WHEN coalesce(($4->>'subtree')::boolean,true) THEN right(lower(data->>'dn'),length($4->>'dn')+1)=','||lower($4->>'dn') ELSE lower(data->>'parent_dn')=lower($4->>'dn') END) AND
 (coalesce($4->>'q','')='' OR strpos(lower(concat_ws(' ',name,data->>'display_name',upn,data->>'sam_account_name',data->>'dn',data->>'sid',data->>'object_guid',data->>'entra_object_id',cloud_match->>'entra_object_id')),lower($4->>'q'))>0)
)
