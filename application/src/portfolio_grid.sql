WITH asset_grid AS NOT MATERIALIZED (
 SELECT a.*,fields->>'asset_name' AS label FROM portfolio_asset_index a
), selected_assets AS MATERIALIZED (
 SELECT a.* FROM asset_grid a WHERE
 ($1='' OR strpos(lower(concat_ws(' ',fields->>'name',fields->>'owner',fields->>'technical_owner',fields->>'purpose')),lower($1))>0)
 AND ($2='' OR coalesce(nullif(fields->>'business_unit',''),'Unknown')=$2)
 AND ($3='' OR fields->>'lifecycle'=$3)
 AND ($4='' OR CASE $4 WHEN 'owner' THEN
  NOT EXISTS(SELECT 1 FROM portfolio_owner_refs r WHERE r.asset_id=a.asset_id AND r.role='business_owner') OR
  EXISTS(SELECT 1 FROM portfolio_owner_refs r WHERE r.asset_id=a.asset_id AND r.role='business_owner' AND
    (SELECT count(DISTINCT (c.kind,lower(c.id))) FROM catalog_choices c WHERE c.kind='user'
      AND (lower(c.tenant_id)=lower(a.tenant_id) OR (lower(a.tenant_id)=lower($8) AND c.tenant_id ~* '^[0-9a-f-]{36}$'))
      AND EXISTS(SELECT 1 FROM source_documents d WHERE d.id=c.source_id AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'collection_contract_version'='2')
      AND CASE WHEN r.identity THEN lower(c.id)=r.value ELSE lower(c.name)=r.value OR lower(c.upn)=r.value OR lower(c.mail)=r.value END)<>1)
 ELSE (fields->>'mapping'='Accepted' AND EXISTS(SELECT 1 FROM asset_application_links l JOIN catalog_choices c ON c.kind='application' AND lower(c.id)=lower(l.service_principal_id)
   WHERE l.asset_id=a.asset_id AND (lower(c.tenant_id)=lower(a.tenant_id) OR (lower(a.tenant_id)=lower($8) AND c.tenant_id ~* '^[0-9a-f-]{36}$'))
   AND EXISTS(SELECT 1 FROM source_documents d WHERE d.id=c.source_id AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'collection_contract_version'='2'))) = ($4='connected') END)
 AND ($5='' OR ((lower(a.tenant_id)=lower($6) OR (lower($6)=lower($8) AND a.tenant_id ~* '^[0-9a-f-]{36}$') OR (lower(a.tenant_id)=lower($8) AND $6 ~* '^[0-9a-f-]{36}$')) AND EXISTS(SELECT 1 FROM portfolio_owner_refs r WHERE r.asset_id=a.asset_id AND r.kind<>'cost_center' AND
  ((r.identity AND r.value=lower($5)) OR (NOT r.identity AND EXISTS(SELECT 1 FROM catalog_choices c WHERE c.kind='user' AND lower(c.id)=lower($5)
   AND (lower(c.tenant_id)=lower(a.tenant_id) OR (lower(a.tenant_id)=lower($8) AND c.tenant_id ~* '^[0-9a-f-]{36}$'))
   AND (lower(c.name)=r.value OR lower(c.upn)=r.value OR lower(c.mail)=r.value)
   AND EXISTS(SELECT 1 FROM source_documents d WHERE d.id=c.source_id AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'collection_contract_version'='2')
   AND (SELECT count(DISTINCT lower(x.id)) FROM catalog_choices x WHERE x.kind='user' AND x.tenant_id=c.tenant_id AND (lower(x.name)=r.value OR lower(x.upn)=r.value OR lower(x.mail)=r.value))=1))))))
), grid AS NOT MATERIALIZED (
 SELECT asset_id AS id,asset_id,fields FROM selected_assets WHERE $7<>'reviews'
 UNION ALL SELECT f.id,f.asset_id,jsonb_build_object('title',coalesce(nullif(f.title,''),f.rule)||' '||a.label,'severity',f.severity,'status',f.status,'assignee',f.assignee,'due',f.due_date)
 FROM findings f JOIN selected_assets a ON a.asset_id=f.asset_id WHERE $7='reviews' AND ($9='all' OR ($9='open' AND f.status<>'Closed') OR f.status=$9)
)
