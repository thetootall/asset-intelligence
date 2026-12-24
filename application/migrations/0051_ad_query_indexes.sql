CREATE FUNCTION public.ad_query_data(body jsonb,kind text) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT (body-'attributes'-'multi_value_attributes')
 || coalesce((SELECT jsonb_object_agg('attributes.'||key,value) FROM jsonb_each(CASE WHEN jsonb_typeof(body->'attributes')='object' THEN body->'attributes' ELSE '{}'::jsonb END)),'{}')
 || coalesce((SELECT jsonb_object_agg('multi_value_attributes.'||key,value) FROM jsonb_each(CASE WHEN jsonb_typeof(body->'multi_value_attributes')='object' THEN body->'multi_value_attributes' ELSE '{}'::jsonb END)),'{}')
 || CASE WHEN kind='Records' THEN jsonb_build_object('member_count',CASE WHEN jsonb_typeof(body->'members')='array' THEN jsonb_array_length(body->'members') END,
 'primary_member_count',CASE WHEN jsonb_typeof(body->'primary_group_members')='array' THEN jsonb_array_length(body->'primary_group_members') END) ELSE '{}'::jsonb END
$fn$;
CREATE FUNCTION public.maintain_ad_fields() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('ad_query_records')); BEGIN
 IF TG_OP<>'INSERT' THEN
  EXECUTE format('UPDATE %I.%I SET count=count-1 WHERE storage=$1 AND tenant_id=$2 AND collection=$3 AND name IN (SELECT jsonb_object_keys($4))',TG_TABLE_SCHEMA,p||'ad_query_fields') USING OLD.storage,OLD.tenant_id,OLD.collection,OLD.data;
  EXECUTE format('DELETE FROM %I.%I WHERE storage=$1 AND tenant_id=$2 AND collection=$3 AND count=0',TG_TABLE_SCHEMA,p||'ad_query_fields') USING OLD.storage,OLD.tenant_id,OLD.collection;
 END IF;
 IF TG_OP<>'DELETE' THEN
  EXECUTE format('INSERT INTO %I.%I AS target(storage,tenant_id,collection,name,count) SELECT $1,$2,$3,jsonb_object_keys($4),1
   ON CONFLICT(storage,tenant_id,collection,name) DO UPDATE SET count=target.count+1',TG_TABLE_SCHEMA,p||'ad_query_fields') USING NEW.storage,NEW.tenant_id,NEW.collection,NEW.data;
 END IF;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.maintain_ad_query_record() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text; origin text; row_key text; t text; body jsonb; col text; ord bigint; BEGIN
 IF right(TG_TABLE_NAME,length('platform_ad_records'))='platform_ad_records' THEN
  p:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('platform_ad_records'));origin:='platform';t:='';
  IF TG_OP<>'INSERT' THEN EXECUTE format('DELETE FROM %I.%I WHERE storage=$1 AND collection=$2 AND record_key=$3',TG_TABLE_SCHEMA,p||'ad_query_records') USING origin,OLD.collection,OLD.object_id; END IF;
  IF TG_OP='DELETE' THEN RETURN NULL; END IF;
  row_key:=NEW.object_id;col:=NEW.collection;ord:=NEW.ordinal;body:=NEW.data;
 ELSE
  p:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records'));origin:='source';
  IF TG_OP<>'INSERT' THEN EXECUTE format('DELETE FROM %I.%I WHERE storage=$1 AND collection=$2 AND record_key=$3',TG_TABLE_SCHEMA,p||'ad_query_records') USING origin,OLD.collection,OLD.row_id::text; END IF;
  IF TG_OP='DELETE' THEN RETURN NULL; END IF;
  IF NEW.source_id<>'onprem_ad' OR NEW.retired_at IS NOT NULL THEN RETURN NULL; END IF;
  row_key:=NEW.row_id::text;t:=NEW.tenant_id;col:=NEW.collection;ord:=NEW.ordinal;body:=NEW.data;
 END IF;
 EXECUTE format('INSERT INTO %I.%I(storage,record_key,tenant_id,collection,ordinal,object_id,profile,data) VALUES($1,$2,$3,$4,$5,$7,$6::jsonb-''attributes''-''multi_value_attributes'',public.ad_query_data($6,$4))',TG_TABLE_SCHEMA,p||'ad_query_records') USING origin,row_key,t,col,ord,body,NEW.object_id;
 RETURN NULL;
END $fn$;

LOCK TABLE platform_ad_records,source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE ad_query_records (
 storage text NOT NULL,record_key text NOT NULL,tenant_id text NOT NULL,collection text NOT NULL,ordinal bigint NOT NULL,object_id text NOT NULL,profile jsonb NOT NULL,data jsonb NOT NULL,
 PRIMARY KEY(storage,collection,record_key)
);
CREATE INDEX ad_query_scope_idx ON ad_query_records(storage,tenant_id,collection,ordinal);
CREATE TABLE ad_query_fields (
 storage text NOT NULL,tenant_id text NOT NULL,collection text NOT NULL,name text NOT NULL,count bigint NOT NULL CHECK(count>=0),
 PRIMARY KEY(storage,tenant_id,collection,name)
);
INSERT INTO ad_query_records SELECT 'platform',object_id,'',collection,ordinal,object_id,data-'attributes'-'multi_value_attributes',public.ad_query_data(data,collection) FROM platform_ad_records
 UNION ALL SELECT 'source',row_id::text,tenant_id,collection,ordinal,object_id,data-'attributes'-'multi_value_attributes',public.ad_query_data(data,collection) FROM source_records WHERE source_id='onprem_ad' AND retired_at IS NULL;
INSERT INTO ad_query_fields SELECT storage,tenant_id,collection,k,count(*) FROM ad_query_records CROSS JOIN LATERAL jsonb_object_keys(data) k GROUP BY storage,tenant_id,collection,k;
CREATE TRIGGER ad_query_fields AFTER INSERT OR UPDATE OR DELETE ON ad_query_records FOR EACH ROW EXECUTE FUNCTION public.maintain_ad_fields();
CREATE TRIGGER ad_query_platform AFTER INSERT OR UPDATE OR DELETE ON platform_ad_records FOR EACH ROW EXECUTE FUNCTION public.maintain_ad_query_record();
CREATE TRIGGER ad_query_source_insert AFTER INSERT ON source_records FOR EACH ROW WHEN(NEW.source_id='onprem_ad') EXECUTE FUNCTION public.maintain_ad_query_record();
CREATE TRIGGER ad_query_source_update AFTER UPDATE ON source_records FOR EACH ROW WHEN(NEW.source_id='onprem_ad' OR OLD.source_id='onprem_ad') EXECUTE FUNCTION public.maintain_ad_query_record();
CREATE TRIGGER ad_query_source_delete AFTER DELETE ON source_records FOR EACH ROW WHEN(OLD.source_id='onprem_ad') EXECUTE FUNCTION public.maintain_ad_query_record();
ANALYZE ad_query_records;
ANALYZE ad_query_fields;

DO $migration$ DECLARE t record; ddl text := $schema$LOCK TABLE platform_ad_records,source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE ad_query_records (
 storage text NOT NULL,record_key text NOT NULL,tenant_id text NOT NULL,collection text NOT NULL,ordinal bigint NOT NULL,object_id text NOT NULL,profile jsonb NOT NULL,data jsonb NOT NULL,
 PRIMARY KEY(storage,collection,record_key)
);
CREATE INDEX ad_query_scope_idx ON ad_query_records(storage,tenant_id,collection,ordinal);
CREATE TABLE ad_query_fields (
 storage text NOT NULL,tenant_id text NOT NULL,collection text NOT NULL,name text NOT NULL,count bigint NOT NULL CHECK(count>=0),
 PRIMARY KEY(storage,tenant_id,collection,name)
);
INSERT INTO ad_query_records SELECT 'platform',object_id,'',collection,ordinal,object_id,data-'attributes'-'multi_value_attributes',public.ad_query_data(data,collection) FROM platform_ad_records
 UNION ALL SELECT 'source',row_id::text,tenant_id,collection,ordinal,object_id,data-'attributes'-'multi_value_attributes',public.ad_query_data(data,collection) FROM source_records WHERE source_id='onprem_ad' AND retired_at IS NULL;
INSERT INTO ad_query_fields SELECT storage,tenant_id,collection,k,count(*) FROM ad_query_records CROSS JOIN LATERAL jsonb_object_keys(data) k GROUP BY storage,tenant_id,collection,k;
CREATE TRIGGER ad_query_fields AFTER INSERT OR UPDATE OR DELETE ON ad_query_records FOR EACH ROW EXECUTE FUNCTION public.maintain_ad_fields();
CREATE TRIGGER ad_query_platform AFTER INSERT OR UPDATE OR DELETE ON platform_ad_records FOR EACH ROW EXECUTE FUNCTION public.maintain_ad_query_record();
CREATE TRIGGER ad_query_source_insert AFTER INSERT ON source_records FOR EACH ROW WHEN(NEW.source_id='onprem_ad') EXECUTE FUNCTION public.maintain_ad_query_record();
CREATE TRIGGER ad_query_source_update AFTER UPDATE ON source_records FOR EACH ROW WHEN(NEW.source_id='onprem_ad' OR OLD.source_id='onprem_ad') EXECUTE FUNCTION public.maintain_ad_query_record();
CREATE TRIGGER ad_query_source_delete AFTER DELETE ON source_records FOR EACH ROW WHEN(OLD.source_id='onprem_ad') EXECUTE FUNCTION public.maintain_ad_query_record();
ANALYZE ad_query_records;
ANALYZE ad_query_fields;
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\mad_query_records\M',quote_ident(t.prefix || '_ad_query_records'),'g'),'\mad_query_fields\M',quote_ident(t.prefix || '_ad_query_fields'),'g'),'\mad_query_scope_idx\M',quote_ident(t.prefix || '_ad_query_scope_idx'),'g'),'\mplatform_ad_records\M',quote_ident(t.prefix || '_platform_ad_records'),'g'),'\msource_records\M',quote_ident(t.prefix || '_source_records'),'g');
  END IF;
 END LOOP;
END $migration$;
