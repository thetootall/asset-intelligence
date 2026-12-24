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
