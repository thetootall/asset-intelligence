WITH accepted_sources AS MATERIALIZED (
 SELECT id,metadata->>'tenant_id' tenant_id,sha256 FROM source_documents
 WHERE metadata->>'collection_status'='Complete' AND metadata->>'collection_contract_version'='2'
), latest_snapshots AS MATERIALIZED (
 SELECT DISTINCT ON(tenant_id) tenant_id,id FROM it_snapshots ORDER BY tenant_id,imported_at DESC,id DESC
), accepted AS NOT MATERIALIZED (
 SELECT f.*,d.sha256 FROM source_application_fields f JOIN accepted_sources d ON d.id=f.source_id
), keys AS (
 SELECT 'entra:'||tenant_id||':'||object_id AS id FROM accepted WHERE source_id='enterprise'
 UNION SELECT id FROM it_applications UNION SELECT id FROM platform_entra_reviews
), records AS (
 SELECT k.id,coalesce(e.tenant_id,w.tenant_id,r.source->>'tenant_id') AS tenant_id,
 coalesce(e.object_id,w.service_principal_id,r.source->>'service_principal_id') AS service_principal_id,
 coalesce(e.data,w.source,r.source) AS s,coalesce(r.management,w.management,'{}') AS m,
 CASE WHEN e.row_id IS NOT NULL THEN p.data ELSE coalesce(w.source,r.source) END AS p,
 CASE WHEN e.row_id IS NOT NULL THEN EXISTS(SELECT 1 FROM accepted a WHERE a.source_id='access' AND a.tenant_id=e.tenant_id AND a.object_id=e.object_id)
 ELSE coalesce(w.source,r.source)->>'access_collection_status' NOT IN ('Unknown','Unavailable','') END AS access_known,
 CASE WHEN e.row_id IS NOT NULL THEN true WHEN w.id IS NULL THEN false
 WHEN EXISTS(SELECT 1 FROM accepted_sources d WHERE d.id='enterprise' AND d.tenant_id=w.tenant_id) THEN false
 ELSE w.snapshot_id=(SELECT id FROM latest_snapshots WHERE tenant_id=w.tenant_id) END AS current,
 e.row_id IS NOT NULL AS live
 FROM keys k LEFT JOIN accepted e ON e.source_id='enterprise' AND k.id='entra:'||e.tenant_id||':'||e.object_id
 LEFT JOIN accepted p ON p.source_id='provisioning' AND p.tenant_id=e.tenant_id AND p.object_id=e.object_id
 LEFT JOIN it_applications w ON w.id=k.id LEFT JOIN platform_entra_reviews r ON r.id=k.id
), facts AS (
 SELECT r.*,coalesce((SELECT count(*) FROM asset_application_links l WHERE l.tenant_id=lower(r.tenant_id) AND l.service_principal_id=lower(r.service_principal_id)),0) AS links,
 coalesce(s->>'microsoft_first_party'='true',lower(s->>'publisher') LIKE '%microsoft%',false) AS microsoft,
 coalesce(m->>'review_status','Unreviewed') AS review,
 coalesce(nullif(s->>'display_name',''),service_principal_id,'Unnamed application') AS name
 FROM records r
), grid AS (
 SELECT id,current,microsoft,name,s,m,p,access_known,links,tenant_id,service_principal_id,
 jsonb_build_object('name',name,'publisher',s->'publisher','enabled',s->'enabled','sso',s->'sso_mode',
 'owners',s->'owner_count','users',p->'effective_user_assignments','provisioning',p->'provisioning_status',
 'portfolio',links,'review',review,'attention',concat_ws(', ',
 CASE WHEN s->>'owner_count'='0' THEN 'No owners' END,
 CASE WHEN NOT coalesce(access_known,false) THEN 'Activity evidence unavailable' END,
 CASE WHEN nullif(s->>'certificate_earliest_expiry','') IS NOT NULL AND left(s->>'certificate_earliest_expiry',10)<=to_char(current_date+30,'YYYY-MM-DD') THEN 'Certificate due or expired' END,
 CASE WHEN live OR jsonb_array_length(coalesce(s->'warnings','[]'))>0 THEN 'Workbook warning' END,
 CASE WHEN NOT current THEN 'Absent from source' END,
 CASE WHEN nullif(m->>'next_review_date','') IS NOT NULL AND left(m->>'next_review_date',10)<=to_char(current_date,'YYYY-MM-DD') THEN 'Review due' END,
 CASE WHEN links=0 THEN 'No portfolio link' END)) AS fields,
 concat_ws(' ',name,service_principal_id,s->>'app_id',s->>'publisher',tenant_id,m->>'technical_owner',s->>'owner_search',s->>'owner_display_names',
 (SELECT string_agg(l.name,' ') FROM asset_application_links l WHERE l.tenant_id=lower(facts.tenant_id) AND l.service_principal_id=lower(facts.service_principal_id))) AS search
 FROM facts
)
