CREATE FUNCTION public.portfolio_effective(s jsonb,m jsonb,k text) RETURNS text LANGUAGE sql IMMUTABLE AS $fn$
 SELECT CASE WHEN k IN ('business_owner','technical_owner') AND (m ? (k||'_ids') OR m->>(k||'_id')='') THEN coalesce(m->>k,'')
 WHEN k='business_unit' AND m ? k THEN coalesce(m->>k,'')
 ELSE coalesce(nullif(nullif(btrim(m->>k),''),'null'),nullif(s->>k,'null'),'') END
$fn$;
CREATE FUNCTION public.portfolio_fields(s jsonb,m jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT jsonb_build_object('name',public.portfolio_effective(s,m,'name')||' '||public.portfolio_effective(s,m,'business_unit'),
 'asset_name',public.portfolio_effective(s,m,'name'),'business_unit',public.portfolio_effective(s,m,'business_unit'),
 'lifecycle',coalesce(nullif(m->>'lifecycle',''),'Unknown'),'owner',public.portfolio_effective(s,m,'business_owner'),
 'technical_owner',public.portfolio_effective(s,m,'technical_owner'),'purpose',coalesce(m->>'purpose',''),
 'mapping',coalesce(m->>'mapping_status','Unreviewed'),'attestation',coalesce(m->>'owner_attestation','Unverified'),
 'renewal',public.portfolio_effective(s,m,'renewal_date'),'notice',m->>'notice_date','review',m->>'next_review_date',
 'cost',s->'annual_cost','completeness',s->'completeness',
 'missing',jsonb_array_length(coalesce(s->'missing_fields','[]')),'warnings',jsonb_array_length(coalesce(s->'source_warnings','[]')))
$fn$;
CREATE FUNCTION public.portfolio_owner_entries(s jsonb,m jsonb)
 RETURNS TABLE(role text,kind text,value text,identity boolean) LANGUAGE sql IMMUTABLE AS $fn$
 WITH roles AS (SELECT unnest(ARRAY['business_owner','technical_owner']) role), entries AS (
 SELECT role,'user'::text kind,lower(v) value,true identity FROM roles CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(m->(role||'_ids'),'[]')) v
 UNION ALL SELECT role,'cost_center',lower(v),true FROM roles CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(m->'technical_cost_center_ids','[]')) v WHERE role='technical_owner'
 UNION ALL SELECT role,'user',lower(m->>(role||'_id')),true FROM roles WHERE NOT m ? (role||'_ids') AND NOT (role='technical_owner' AND m ? 'technical_cost_center_ids') AND coalesce(m->>(role||'_id'),'')<>''
 UNION ALL SELECT role,CASE role WHEN 'technical_owner' THEN 'any_owner' ELSE 'user' END,lower(btrim(v)),false
 FROM roles CROSS JOIN LATERAL regexp_split_to_table(public.portfolio_effective(s,m,role),E'[;\r\n]') v
 WHERE NOT m ? (role||'_ids') AND NOT (role='technical_owner' AND m ? 'technical_cost_center_ids') AND coalesce(m->>(role||'_id'),'')=''
 ) SELECT DISTINCT role,kind,value,identity FROM entries WHERE value<>'' AND value<>'null'
$fn$;
CREATE FUNCTION public.maintain_portfolio_index() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('assets')); BEGIN
 IF TG_OP='DELETE' THEN RETURN NULL; END IF;
 EXECUTE format('INSERT INTO %I.%I(asset_id,tenant_id,name,slug,fields) VALUES($1,$2,$3,$4,$5) ON CONFLICT(asset_id) DO UPDATE SET tenant_id=EXCLUDED.tenant_id,name=EXCLUDED.name,slug=EXCLUDED.slug,fields=EXCLUDED.fields',TG_TABLE_SCHEMA,p||'portfolio_asset_index')
 USING NEW.id,coalesce(NEW.source->>'tenant',''),public.portfolio_effective(NEW.source,NEW.management,'name'),public.catalog_normalized_name(public.portfolio_effective(NEW.source,NEW.management,'name')),public.portfolio_fields(NEW.source,NEW.management);
 EXECUTE format('DELETE FROM %I.%I WHERE asset_id=$1',TG_TABLE_SCHEMA,p||'portfolio_owner_refs') USING NEW.id;
 EXECUTE format('INSERT INTO %I.%I SELECT $1,r.* FROM public.portfolio_owner_entries($2,$3) r',TG_TABLE_SCHEMA,p||'portfolio_owner_refs') USING NEW.id,NEW.source,NEW.management;
 RETURN NULL;
END $fn$;

CREATE TABLE portfolio_asset_index(asset_id text PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,tenant_id text NOT NULL,name text NOT NULL,slug text NOT NULL,fields jsonb NOT NULL);
CREATE INDEX portfolio_asset_name_idx ON portfolio_asset_index(lower(name),asset_id);
CREATE INDEX portfolio_asset_slug_idx ON portfolio_asset_index(slug,asset_id);
CREATE TABLE portfolio_owner_refs(asset_id text NOT NULL REFERENCES portfolio_asset_index(asset_id) ON DELETE CASCADE,role text NOT NULL,kind text NOT NULL,value text NOT NULL,identity boolean NOT NULL,PRIMARY KEY(asset_id,role,kind,value,identity));
CREATE INDEX portfolio_owner_identity_idx ON portfolio_owner_refs(value,kind,identity,asset_id);
CREATE TRIGGER portfolio_index_maintained AFTER INSERT OR UPDATE OF source,management ON assets FOR EACH ROW EXECUTE FUNCTION public.maintain_portfolio_index();
INSERT INTO portfolio_asset_index SELECT id,coalesce(source->>'tenant',''),public.portfolio_effective(source,management,'name'),public.catalog_normalized_name(public.portfolio_effective(source,management,'name')),public.portfolio_fields(source,management) FROM assets;
INSERT INTO portfolio_owner_refs SELECT a.id,r.* FROM assets a CROSS JOIN LATERAL public.portfolio_owner_entries(a.source,a.management) r;

DO $migration$ DECLARE t record; ddl text := $schema$CREATE TABLE portfolio_asset_index(asset_id text PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,tenant_id text NOT NULL,name text NOT NULL,slug text NOT NULL,fields jsonb NOT NULL);
CREATE INDEX portfolio_asset_name_idx ON portfolio_asset_index(lower(name),asset_id);
CREATE INDEX portfolio_asset_slug_idx ON portfolio_asset_index(slug,asset_id);
CREATE TABLE portfolio_owner_refs(asset_id text NOT NULL REFERENCES portfolio_asset_index(asset_id) ON DELETE CASCADE,role text NOT NULL,kind text NOT NULL,value text NOT NULL,identity boolean NOT NULL,PRIMARY KEY(asset_id,role,kind,value,identity));
CREATE INDEX portfolio_owner_identity_idx ON portfolio_owner_refs(value,kind,identity,asset_id);
CREATE TRIGGER portfolio_index_maintained AFTER INSERT OR UPDATE OF source,management ON assets FOR EACH ROW EXECUTE FUNCTION public.maintain_portfolio_index();
INSERT INTO portfolio_asset_index SELECT id,coalesce(source->>'tenant',''),public.portfolio_effective(source,management,'name'),public.catalog_normalized_name(public.portfolio_effective(source,management,'name')),public.portfolio_fields(source,management) FROM assets;
INSERT INTO portfolio_owner_refs SELECT a.id,r.* FROM assets a CROSS JOIN LATERAL public.portfolio_owner_entries(a.source,a.management) r;
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\mportfolio_asset_index\M',quote_ident(t.prefix || '_portfolio_asset_index'),'g'),'\mportfolio_owner_refs\M',quote_ident(t.prefix || '_portfolio_owner_refs'),'g'),'\mportfolio_asset_name_idx\M',quote_ident(t.prefix || '_portfolio_asset_name_idx'),'g'),'\mportfolio_asset_slug_idx\M',quote_ident(t.prefix || '_portfolio_asset_slug_idx'),'g'),'\mportfolio_owner_identity_idx\M',quote_ident(t.prefix || '_portfolio_owner_identity_idx'),'g'),'\massets\M',quote_ident(t.prefix || '_assets'),'g');
  END IF;
 END LOOP;
END $migration$;
