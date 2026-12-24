WITH identity_labels AS MATERIALIZED (
 SELECT DISTINCT label FROM catalog_choices c CROSS JOIN LATERAL (VALUES(lower(c.name)),(lower(c.upn)),(lower(c.mail))) v(label)
 WHERE c.kind='user' AND lower(c.id)=lower($2) AND lower(c.tenant_id)=lower($1) AND label<>''
 AND EXISTS(SELECT 1 FROM source_documents d WHERE d.id=c.source_id AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'collection_contract_version'='2')
), refs AS MATERIALIZED (
 SELECT r.* FROM portfolio_owner_refs r WHERE (r.identity AND r.kind='user' AND r.value=lower($2)) OR (NOT r.identity AND r.value IN(SELECT label FROM identity_labels))
), matched AS (
 SELECT DISTINCT a.asset_id,a.name,r.role,CASE WHEN r.identity THEN 'Reviewed catalog identity' ELSE 'Unique exact inventory owner entry' END basis
 FROM refs r JOIN portfolio_asset_index a ON a.asset_id=r.asset_id WHERE lower(a.tenant_id) IN(lower($1),lower($3))
 AND (r.identity OR (SELECT count(DISTINCT(c.kind,lower(c.id))) FROM catalog_choices c
 WHERE (c.kind='user' OR (r.kind='any_owner' AND c.kind='cost_center')) AND lower(c.tenant_id) IN(lower($1),lower($3))
 AND (lower(c.name)=r.value OR lower(c.upn)=r.value OR lower(c.mail)=r.value OR (c.kind='cost_center' AND lower(c.id)=r.value))
 AND (c.source_id IS NULL OR EXISTS(SELECT 1 FROM source_documents d WHERE d.id=c.source_id AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'collection_contract_version'='2')))=1)
)
SELECT jsonb_build_object('id',asset_id,'name',name,'role',role,'basis',basis) data,count(*) OVER() total FROM matched ORDER BY lower(name),asset_id,role LIMIT 101
