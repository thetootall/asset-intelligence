-- Candidate search keys only. Rust still applies the recorded matching rules and warnings.
CREATE FUNCTION public.approval_text(v jsonb) RETURNS text LANGUAGE sql IMMUTABLE AS $fn$
 SELECT coalesce(string_agg(s #>> '{}',' '),'') FROM jsonb_path_query(coalesce(v,'null'),'strict $.** ? (@.type() == "string")') s
$fn$;
CREATE FUNCTION public.approval_names(value text) RETURNS text[] LANGUAGE plpgsql IMMUTABLE AS $fn$
DECLARE words text[]; full_name text; short_name text; BEGIN
 SELECT array_agg(w ORDER BY n) INTO words FROM regexp_split_to_table(lower(coalesce(value,'')),'[^[:alnum:]]+') WITH ORDINALITY t(w,n)
 WHERE w<>'' AND w NOT IN ('inc','llc','ltd','limited','corporation','corp');
 full_name:=array_to_string(words,' ');
 WHILE coalesce(words[1],'') IN ('datasite','grata','sherpany','blueflame','ansarada','firmex','mergerlinks','sealk','valu8') LOOP words:=words[2:]; END LOOP;
 WHILE coalesce(words[cardinality(words)],'') IN ('sso','saml','oidc','enterprise') LOOP words:=words[:cardinality(words)-1]; END LOOP;
 short_name:=array_to_string(words,' ');
 RETURN ARRAY(SELECT DISTINCT n FROM unnest(ARRAY[full_name,short_name]) n WHERE length(n)>2);
END $fn$;
CREATE FUNCTION public.approval_match_terms(names text[]) RETURNS text[] LANGUAGE sql IMMUTABLE AS $fn$
 SELECT coalesce(array_agg(DISTINCT term),ARRAY[]::text[]) FROM (
 SELECT 'n:'||n term FROM unnest(names) n UNION SELECT 's:'||replace(n,' ','') FROM unnest(names) n
 UNION SELECT 'f:'||CASE w WHEN 'langsmith' THEN 'langchain' ELSE w END FROM unnest(names) n CROSS JOIN LATERAL regexp_split_to_table(n,' ') w
 WHERE w IN ('chatgpt','claude','cursor','langchain','langsmith','perplexity')) t
$fn$;
CREATE FUNCTION public.approval_hosts(value jsonb) RETURNS text[] LANGUAGE sql IMMUTABLE AS $fn$
 WITH hosts AS (SELECT DISTINCT lower(rtrim(m[1],')[],;"''')) h FROM regexp_matches(public.approval_text(value),$rx$[[:alpha:]][[:alnum:]+.-]*://(?:[^/@[:space:]]+@)?([^/:?#[:space:]"]+)$rx$,'g') m)
 SELECT coalesce(array_agg(h),ARRAY[]::text[]) FROM hosts WHERE NOT EXISTS(SELECT 1 FROM unnest(ARRAY['microsoft.com','microsoftonline.com','windows.net','azure.com','azurewebsites.net','google.com','googleapis.com','amazonaws.com','workos.com','okta.com','auth0.com','atlassian.net','github.com','datasite.com','dsitei.com','localhost']) ignored WHERE h=ignored OR h LIKE '%.'||ignored)
$fn$;
CREATE FUNCTION public.approval_host_suffixes(hosts text[]) RETURNS text[] LANGUAGE sql IMMUTABLE AS $fn$
 SELECT coalesce(array_agg(DISTINCT array_to_string(parts[n:],'.')),ARRAY[]::text[]) FROM unnest(hosts) h CROSS JOIN LATERAL (SELECT string_to_array(h,'.') parts) p CROSS JOIN LATERAL generate_series(1,cardinality(parts)) n
$fn$;
CREATE FUNCTION public.approval_reference_keys(v jsonb) RETURNS text[] LANGUAGE sql IMMUTABLE AS $fn$
 SELECT coalesce(array_agg(DISTINCT m[1]),ARRAY[]::text[]) FROM regexp_matches(public.approval_text(v),'(?:^|[^[:alnum:]-])(ITSEC-[0-9]+)(?=$|[^[:alnum:]-])','g') m
$fn$;
CREATE FUNCTION public.approval_search_row(kind text,body jsonb)
 RETURNS TABLE(terms text[],official_names text[],domains text[],domain_suffixes text[],svr_refs text[],narrative text,offboarding boolean) LANGUAGE sql IMMUTABLE AS $fn$
 WITH fields AS (SELECT CASE kind WHEN 'svr' THEN public.approval_names(body->>'OfficialApplicationName')||public.approval_names(body->>'VendorName')
 ELSE public.approval_names(body->>'name')||public.approval_names(body->>'vendor') END names,
 public.approval_hosts(CASE kind WHEN 'svr' THEN body->'Description' ELSE body->'endpoints' END) hosts)
 SELECT public.approval_match_terms(CASE WHEN cardinality(names)=0 AND kind='svr' THEN public.approval_names(body->>'Summary') ELSE names END),
 public.approval_names(body->>'OfficialApplicationName'),hosts,public.approval_host_suffixes(hosts),public.approval_reference_keys(body->'Description'),
 CASE WHEN kind='svr' THEN public.approval_text(body->'Description') ELSE '' END,coalesce(body->>'AssessmentType','') LIKE '%Offboarding%' FROM fields
$fn$;
CREATE FUNCTION public.maintain_approval_search() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text; origin text; key text; kind text; body jsonb; object text; tenant text; BEGIN
 IF TG_TABLE_NAME LIKE '%source_entity_profiles' THEN
  IF (TG_OP='DELETE' OR NEW.source_id NOT IN ('svr','enterprise')) AND (TG_OP='INSERT' OR OLD.source_id NOT IN ('svr','enterprise')) THEN RETURN NULL; END IF;
  p:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_entity_profiles'));origin:='entity';key:=(CASE WHEN TG_OP='DELETE' THEN OLD.row_id ELSE NEW.row_id END)::text;
 ELSE p:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('assets'));origin:='asset';key:=CASE WHEN TG_OP='DELETE' THEN OLD.id ELSE NEW.id END; END IF;
 EXECUTE format('DELETE FROM %I.%I WHERE origin=$1 AND origin_id=$2',TG_TABLE_SCHEMA,p||'approval_search') USING origin,key;
 IF TG_OP='DELETE' THEN RETURN NULL; END IF;
 IF origin='entity' THEN
  IF NEW.retired_at IS NOT NULL OR NOT ((NEW.source_id='enterprise' AND NEW.collection='Resources') OR (NEW.source_id='svr' AND NEW.collection='Records')) THEN RETURN NULL; END IF;
  tenant:=NEW.tenant_id;
  IF NEW.source_id='svr' THEN kind:='svr';body:=NEW.data;object:=coalesce(NEW.data->>'SvrRequestKey','');
  ELSE kind:='application';object:=NEW.object_id;body:=jsonb_build_object('name',NEW.data->'DisplayName','endpoints',jsonb_build_array(NEW.data->'SamlEntityIds',NEW.data->'SamlReplyUrls',NEW.data->'SamlSignOnUrl',NEW.data->'OidcRedirectUris',NEW.data->'ReplyUrls',NEW.data->'Homepage',NEW.data->'LoginUrl')); END IF;
 ELSE kind:='asset';object:=NEW.id;tenant:=coalesce(NEW.source->>'tenant','');body:=jsonb_build_object('name',public.portfolio_effective(NEW.source,NEW.management,'name'),'vendor',NEW.source#>'{source_fields,VendorName}'); END IF;
 EXECUTE format('INSERT INTO %I.%I SELECT $1,$2,$3,$4,$5,s.* FROM public.approval_search_row($3,$6) s',TG_TABLE_SCHEMA,p||'approval_search') USING origin,key,kind,object,tenant,body;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.maintain_portfolio_revision() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('assets')); BEGIN
 EXECUTE format('UPDATE %I.%I SET revision=revision+1',TG_TABLE_SCHEMA,p||'portfolio_catalog_revision'); RETURN NULL;
END $fn$;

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

DO $migration$ DECLARE t record; ddl text := $schema$CREATE TABLE approval_search(origin text NOT NULL,origin_id text NOT NULL,kind text NOT NULL,id text NOT NULL,tenant_id text NOT NULL,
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
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\mapproval_search\M',quote_ident(t.prefix || '_approval_search'),'g'),'\mportfolio_catalog_revision\M',quote_ident(t.prefix || '_portfolio_catalog_revision'),'g'),'\mapproval_identity_idx\M',quote_ident(t.prefix || '_approval_identity_idx'),'g'),'\mapproval_terms_idx\M',quote_ident(t.prefix || '_approval_terms_idx'),'g'),'\mapproval_domains_idx\M',quote_ident(t.prefix || '_approval_domains_idx'),'g'),'\mapproval_domain_suffix_idx\M',quote_ident(t.prefix || '_approval_domain_suffix_idx'),'g'),'\mapproval_offboard_idx\M',quote_ident(t.prefix || '_approval_offboard_idx'),'g'),'\msource_entity_profiles\M',quote_ident(t.prefix || '_source_entity_profiles'),'g'),'\massets\M',quote_ident(t.prefix || '_assets'),'g');
  END IF;
 END LOOP;
END $migration$;
