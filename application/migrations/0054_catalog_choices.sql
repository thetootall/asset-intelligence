CREATE FUNCTION public.catalog_grams(value text) RETURNS text[] LANGUAGE sql IMMUTABLE AS $fn$
 SELECT coalesce(array_agg(DISTINCT substring(lower(value),i,2)),ARRAY[]::text[]) FROM generate_series(1,length(value)-1) i
$fn$;
CREATE FUNCTION public.catalog_normalized_name(value text) RETURNS text LANGUAGE sql IMMUTABLE AS $fn$
 SELECT trim(both '-' FROM regexp_replace(lower(trim(value)),'[^[:alnum:]]+','-','g'))
$fn$;
CREATE FUNCTION public.catalog_entity_choices(source text,collection text,tenant text,object text,body jsonb)
 RETURNS TABLE(kind text,tenant_id text,id text,name text,upn text,mail text,app_id text,source_id text,enabled boolean,data jsonb)
 LANGUAGE sql IMMUTABLE AS $fn$
 SELECT CASE source WHEN 'users' THEN 'user' WHEN 'groups' THEN 'group' ELSE 'application' END,tenant,object,
 coalesce(body->>'DisplayName',''),coalesce(body->>'UserPrincipalName',''),coalesce(body->>'Mail',''),coalesce(body->>'AppId',''),source,
 CASE body->>'AccountEnabled' WHEN 'true' THEN true WHEN 'false' THEN false END,'{}'::jsonb
 WHERE (source='users' AND collection='Users') OR (source IN ('groups','enterprise') AND collection='Resources')
 UNION ALL
 SELECT 'cost_center',tenant,code,coalesce(nullif(body->>'WorkdayCostCenterCodeName',''),code),'','','',source,NULL,
 jsonb_build_object('code',code,'basis','Retained directory or inventory cost center')
 FROM (SELECT coalesce(nullif(btrim(body->>'WorkdayCostCenterCode'),''),nullif(btrim(body#>>'{EmployeeOrgData,CostCenter}'),''),nullif(btrim(body->>'WorkdayCostCenterCodeName'),'')) code) c
 WHERE source='users' AND collection='Users' AND code IS NOT NULL
$fn$;
CREATE FUNCTION public.catalog_asset_choices(object text,source jsonb,management jsonb)
 RETURNS TABLE(kind text,tenant_id text,id text,name text,upn text,mail text,app_id text,source_id text,enabled boolean,data jsonb)
 LANGUAGE sql IMMUTABLE AS $fn$
 SELECT 'asset',coalesce(source->>'tenant',''),object,coalesce(nullif(management->>'name',''),source->>'name',''),'','','',NULL::text,NULL::boolean,
 jsonb_build_object('business_unit',coalesce(management->>'business_unit',source->>'business_unit',''))
 UNION ALL
 SELECT 'cost_center',coalesce(source->>'tenant',''),code,code,'','','',NULL::text,NULL::boolean,
 jsonb_build_object('code',code,'basis','Retained directory or inventory cost center')
 FROM (SELECT nullif(btrim(source#>>'{source_fields,CostCenter}'),'') code) c WHERE code IS NOT NULL
$fn$;
CREATE FUNCTION public.maintain_catalog_choices() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text; origin text; key text; BEGIN
 IF TG_TABLE_NAME LIKE '%source_entity_profiles' THEN
  p:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_entity_profiles')); origin:='entity';
  key:=CASE WHEN TG_OP='DELETE' THEN OLD.row_id ELSE NEW.row_id END::text;
 ELSE
  p:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('assets')); origin:='asset';
  key:=CASE WHEN TG_OP='DELETE' THEN OLD.id ELSE NEW.id END;
 END IF;
 -- Only derived choices for this single input identity are replaced.
 EXECUTE format('DELETE FROM %I.%I WHERE origin=$1 AND origin_id=$2',TG_TABLE_SCHEMA,p||'catalog_choices') USING origin,key;
 IF TG_OP<>'DELETE' THEN
  IF origin='entity' THEN
   IF NEW.retired_at IS NULL THEN
    EXECUTE format('INSERT INTO %I.%I SELECT $1,$2,c.* FROM public.catalog_entity_choices($3,$4,$5,$6,$7) c',TG_TABLE_SCHEMA,p||'catalog_choices')
     USING origin,key,NEW.source_id,NEW.collection,NEW.tenant_id,NEW.object_id,NEW.data;
   END IF;
  ELSE
   EXECUTE format('INSERT INTO %I.%I SELECT $1,$2,c.* FROM public.catalog_asset_choices($2,$3,$4) c',TG_TABLE_SCHEMA,p||'catalog_choices')
    USING origin,key,NEW.source,NEW.management;
  END IF;
 END IF;
 RETURN NULL;
END $fn$;

-- Narrow, indexed directory/asset choices. No source payload is read by typeahead.
CREATE TABLE catalog_choices (
 origin text NOT NULL, origin_id text NOT NULL, kind text NOT NULL, tenant_id text NOT NULL,
 id text NOT NULL, name text NOT NULL, upn text NOT NULL, mail text NOT NULL, app_id text NOT NULL,
 source_id text, enabled boolean, data jsonb NOT NULL,
 PRIMARY KEY(origin,origin_id,kind,id)
);
CREATE INDEX catalog_choices_identity_idx ON catalog_choices(kind,lower(id),tenant_id);
CREATE INDEX catalog_choices_name_idx ON catalog_choices(kind,lower(name),id);
CREATE INDEX catalog_choices_upn_idx ON catalog_choices(kind,lower(upn),tenant_id);
CREATE INDEX catalog_choices_mail_idx ON catalog_choices(kind,lower(mail),tenant_id);
CREATE INDEX catalog_choices_normalized_idx ON catalog_choices(kind,public.catalog_normalized_name(name),tenant_id);
CREATE INDEX catalog_choices_search_idx ON catalog_choices USING gin(public.catalog_grams(name||' '||upn||' '||mail||' '||app_id||' '||id));
INSERT INTO catalog_choices SELECT 'entity',r.row_id::text,c.* FROM source_entity_profiles r
 CROSS JOIN LATERAL public.catalog_entity_choices(r.source_id,r.collection,r.tenant_id,r.object_id,r.data) c
 WHERE r.retired_at IS NULL;
INSERT INTO catalog_choices SELECT 'asset',a.id,c.* FROM assets a
 CROSS JOIN LATERAL public.catalog_asset_choices(a.id,a.source,a.management) c;
CREATE TRIGGER catalog_entity_choices AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles
 FOR EACH ROW EXECUTE FUNCTION public.maintain_catalog_choices();
CREATE TRIGGER catalog_asset_choices AFTER INSERT OR UPDATE OR DELETE ON assets
 FOR EACH ROW EXECUTE FUNCTION public.maintain_catalog_choices();
ANALYZE catalog_choices;

DO $migration$ DECLARE t record; ddl text := $schema$-- Narrow, indexed directory/asset choices. No source payload is read by typeahead.
CREATE TABLE catalog_choices (
 origin text NOT NULL, origin_id text NOT NULL, kind text NOT NULL, tenant_id text NOT NULL,
 id text NOT NULL, name text NOT NULL, upn text NOT NULL, mail text NOT NULL, app_id text NOT NULL,
 source_id text, enabled boolean, data jsonb NOT NULL,
 PRIMARY KEY(origin,origin_id,kind,id)
);
CREATE INDEX catalog_choices_identity_idx ON catalog_choices(kind,lower(id),tenant_id);
CREATE INDEX catalog_choices_name_idx ON catalog_choices(kind,lower(name),id);
CREATE INDEX catalog_choices_upn_idx ON catalog_choices(kind,lower(upn),tenant_id);
CREATE INDEX catalog_choices_mail_idx ON catalog_choices(kind,lower(mail),tenant_id);
CREATE INDEX catalog_choices_normalized_idx ON catalog_choices(kind,public.catalog_normalized_name(name),tenant_id);
CREATE INDEX catalog_choices_search_idx ON catalog_choices USING gin(public.catalog_grams(name||' '||upn||' '||mail||' '||app_id||' '||id));
INSERT INTO catalog_choices SELECT 'entity',r.row_id::text,c.* FROM source_entity_profiles r
 CROSS JOIN LATERAL public.catalog_entity_choices(r.source_id,r.collection,r.tenant_id,r.object_id,r.data) c
 WHERE r.retired_at IS NULL;
INSERT INTO catalog_choices SELECT 'asset',a.id,c.* FROM assets a
 CROSS JOIN LATERAL public.catalog_asset_choices(a.id,a.source,a.management) c;
CREATE TRIGGER catalog_entity_choices AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles
 FOR EACH ROW EXECUTE FUNCTION public.maintain_catalog_choices();
CREATE TRIGGER catalog_asset_choices AFTER INSERT OR UPDATE OR DELETE ON assets
 FOR EACH ROW EXECUTE FUNCTION public.maintain_catalog_choices();
ANALYZE catalog_choices;
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\mcatalog_choices\M',quote_ident(t.prefix || '_catalog_choices'),'g'),'\mcatalog_choices_identity_idx\M',quote_ident(t.prefix || '_catalog_choices_identity_idx'),'g'),'\mcatalog_choices_name_idx\M',quote_ident(t.prefix || '_catalog_choices_name_idx'),'g'),'\mcatalog_choices_upn_idx\M',quote_ident(t.prefix || '_catalog_choices_upn_idx'),'g'),'\mcatalog_choices_mail_idx\M',quote_ident(t.prefix || '_catalog_choices_mail_idx'),'g'),'\mcatalog_choices_normalized_idx\M',quote_ident(t.prefix || '_catalog_choices_normalized_idx'),'g'),'\mcatalog_choices_search_idx\M',quote_ident(t.prefix || '_catalog_choices_search_idx'),'g'),'\msource_entity_profiles\M',quote_ident(t.prefix || '_source_entity_profiles'),'g'),'\massets\M',quote_ident(t.prefix || '_assets'),'g');
  END IF;
 END LOOP;
END $migration$;
