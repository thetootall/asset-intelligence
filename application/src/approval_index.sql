CREATE TABLE approval_search(origin text NOT NULL,origin_id text NOT NULL,kind text NOT NULL,id text NOT NULL,tenant_id text NOT NULL,
 terms text[] NOT NULL,official_names text[] NOT NULL,domains text[] NOT NULL,domain_suffixes text[] NOT NULL,svr_refs text[] NOT NULL,narrative text NOT NULL,offboarding boolean NOT NULL,PRIMARY KEY(origin,origin_id));
CREATE INDEX approval_identity_idx ON approval_search(kind,id);
CREATE INDEX approval_terms_idx ON approval_search USING gin(terms);
CREATE INDEX approval_domains_idx ON approval_search USING gin(domains);
CREATE INDEX approval_domain_suffix_idx ON approval_search USING gin(domain_suffixes);
CREATE INDEX approval_offboard_idx ON approval_search USING gin(official_names) WHERE kind='svr' AND offboarding;
INSERT INTO approval_search SELECT 'entity',e.row_id::text,'svr',coalesce(e.data->>'SvrRequestKey',''),e.tenant_id,s.* FROM source_entity_profiles e CROSS JOIN LATERAL public.approval_search_row('svr',e.data) s WHERE source_id='svr' AND collection='Records' AND retired_at IS NULL;
INSERT INTO approval_search SELECT 'entity',e.row_id::text,'application',e.object_id,e.tenant_id,s.* FROM source_entity_profiles e
 CROSS JOIN LATERAL public.approval_search_row('application',jsonb_build_object('name',e.data->'DisplayName','endpoints',jsonb_build_array(e.data->'SamlEntityIds',e.data->'SamlReplyUrls',e.data->'SamlSignOnUrl',e.data->'OidcRedirectUris',e.data->'ReplyUrls',e.data->'Homepage',e.data->'LoginUrl'))) s WHERE source_id='enterprise' AND collection='Resources' AND retired_at IS NULL;
INSERT INTO approval_search SELECT 'asset',a.id,'asset',a.id,coalesce(a.source->>'tenant',''),s.* FROM assets a CROSS JOIN LATERAL public.approval_search_row('asset',jsonb_build_object('name',public.portfolio_effective(a.source,a.management,'name'),'vendor',a.source#>'{source_fields,VendorName}')) s;
CREATE TRIGGER approval_search_entity AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_approval_search();
CREATE TRIGGER approval_search_asset AFTER INSERT OR UPDATE OR DELETE ON assets FOR EACH ROW EXECUTE FUNCTION public.maintain_approval_search();
CREATE TABLE portfolio_catalog_revision(singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),revision bigint NOT NULL);
INSERT INTO portfolio_catalog_revision VALUES(true,0);
CREATE TRIGGER portfolio_revision AFTER INSERT OR UPDATE OR DELETE ON assets FOR EACH STATEMENT EXECUTE FUNCTION public.maintain_portfolio_revision();
