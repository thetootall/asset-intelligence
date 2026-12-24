CREATE FUNCTION public.shadow_app_rows(source text,body jsonb)
 RETURNS TABLE(slot bigint,role text,selected boolean,catalog boolean,app jsonb) LANGUAGE sql IMMUTABLE AS $fn$
 SELECT 1::bigint,'App',coalesce((body->>'Selected')::boolean,false),true,body->'App'
 WHERE source='defender_cloud_apps' AND body->>'Kind'='App'
 UNION ALL SELECT ordinality,'App',true,jsonb_typeof(body->'Catalog') IS DISTINCT FROM 'array',a
 FROM jsonb_array_elements(CASE WHEN source='shadow_ai' THEN coalesce(body->'Apps','[]') ELSE '[]'::jsonb END) WITH ORDINALITY x(a,ordinality)
 UNION ALL SELECT ordinality,'Catalog',false,true,a
 FROM jsonb_array_elements(CASE WHEN source='shadow_ai' THEN coalesce(body->'Catalog','[]') ELSE '[]'::jsonb END) WITH ORDINALITY x(a,ordinality)
$fn$;
CREATE FUNCTION public.maintain_shadow_catalog() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_records')); BEGIN
 EXECUTE format('INSERT INTO %I.%I AS target(row_id,slot,role,source_id,tenant_id,selected,catalog,data)
 SELECT $1,slot,role,$2,$3,selected,catalog,app-''Users'' FROM public.shadow_app_rows($2,$4)
 ON CONFLICT(row_id,slot,role) DO UPDATE SET source_id=EXCLUDED.source_id,tenant_id=EXCLUDED.tenant_id,selected=EXCLUDED.selected,catalog=EXCLUDED.catalog,data=EXCLUDED.data
 WHERE (target.source_id,target.tenant_id,target.selected,target.catalog,target.data) IS DISTINCT FROM (EXCLUDED.source_id,EXCLUDED.tenant_id,EXCLUDED.selected,EXCLUDED.catalog,EXCLUDED.data)',TG_TABLE_SCHEMA,p||'source_shadow_apps') USING NEW.row_id,NEW.source_id,NEW.tenant_id,NEW.data;
 EXECUTE format('DELETE FROM %I.%I p WHERE row_id=$1 AND NOT EXISTS(SELECT 1 FROM public.shadow_app_rows($2,$3) n WHERE n.slot=p.slot AND n.role=p.role)',TG_TABLE_SCHEMA,p||'source_shadow_apps') USING NEW.row_id,NEW.source_id,NEW.data;
 EXECUTE format('INSERT INTO %I.%I(row_id,slot,role,identifier) SELECT DISTINCT $1,a.slot,a.role,btrim(u->>''userIdentifier'') FROM public.shadow_app_rows($2,$3) a CROSS JOIN LATERAL jsonb_array_elements(coalesce(a.app->''Users'',''[]'')) u
 WHERE nullif(btrim(u->>''userIdentifier''),'''') IS NOT NULL ON CONFLICT DO NOTHING',TG_TABLE_SCHEMA,p||'source_shadow_people') USING NEW.row_id,NEW.source_id,NEW.data;
 EXECUTE format('DELETE FROM %I.%I p WHERE row_id=$1 AND NOT EXISTS(SELECT 1 FROM public.shadow_app_rows($2,$3) a CROSS JOIN LATERAL jsonb_array_elements(coalesce(a.app->''Users'',''[]'')) u WHERE a.slot=p.slot AND a.role=p.role AND btrim(u->>''userIdentifier'')=p.identifier)',TG_TABLE_SCHEMA,p||'source_shadow_people') USING NEW.row_id,NEW.source_id,NEW.data;
 RETURN NULL;
END $fn$;

LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_shadow_apps (
 row_id bigint REFERENCES source_records(row_id) ON DELETE CASCADE,slot bigint,role text,source_id text NOT NULL,tenant_id text NOT NULL,
 selected boolean NOT NULL,catalog boolean NOT NULL,data jsonb NOT NULL,PRIMARY KEY(row_id,slot,role)
);
CREATE INDEX source_shadow_apps_scope_idx ON source_shadow_apps(tenant_id,source_id,catalog,selected);
CREATE INDEX source_shadow_app_id_idx ON source_shadow_apps(tenant_id,source_id,(data->>'id')) WHERE catalog;
CREATE TABLE source_shadow_people (
 row_id bigint,slot bigint,role text,identifier text NOT NULL,PRIMARY KEY(row_id,slot,role,identifier),
 FOREIGN KEY(row_id,slot,role) REFERENCES source_shadow_apps(row_id,slot,role) ON DELETE CASCADE
);
CREATE INDEX source_shadow_people_identity_idx ON source_shadow_people(lower(identifier),row_id,slot,role);
INSERT INTO source_shadow_apps SELECT r.row_id,a.slot,a.role,r.source_id,r.tenant_id,a.selected,a.catalog,a.app-'Users'
 FROM source_records r CROSS JOIN LATERAL public.shadow_app_rows(r.source_id,r.data) a WHERE r.source_id IN ('defender_cloud_apps','shadow_ai') AND r.collection='Resources';
INSERT INTO source_shadow_people SELECT DISTINCT r.row_id,a.slot,a.role,btrim(u->>'userIdentifier')
 FROM source_records r CROSS JOIN LATERAL public.shadow_app_rows(r.source_id,r.data) a CROSS JOIN LATERAL jsonb_array_elements(coalesce(a.app->'Users','[]')) u
 WHERE r.source_id IN ('defender_cloud_apps','shadow_ai') AND r.collection='Resources' AND nullif(btrim(u->>'userIdentifier'),'') IS NOT NULL;
CREATE TRIGGER source_shadow_catalog AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('defender_cloud_apps','shadow_ai') AND NEW.collection='Resources') EXECUTE FUNCTION public.maintain_shadow_catalog();
CREATE INDEX source_endpoint_actor_idx ON source_endpoint_summaries(tenant_id,source_id,lower(data->>'AccountObjectId')) WHERE active;
CREATE INDEX source_endpoint_upn_idx ON source_endpoint_summaries(tenant_id,source_id,lower(data->>'AccountUpn')) WHERE active;
CREATE INDEX source_endpoint_directory_device_idx ON source_endpoint_summaries(tenant_id,source_id,lower(data->>'AadDeviceId')) WHERE active;
ANALYZE source_shadow_apps;
ANALYZE source_shadow_people;

DO $migration$ DECLARE t record; ddl text := $schema$LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_shadow_apps (
 row_id bigint REFERENCES source_records(row_id) ON DELETE CASCADE,slot bigint,role text,source_id text NOT NULL,tenant_id text NOT NULL,
 selected boolean NOT NULL,catalog boolean NOT NULL,data jsonb NOT NULL,PRIMARY KEY(row_id,slot,role)
);
CREATE INDEX source_shadow_apps_scope_idx ON source_shadow_apps(tenant_id,source_id,catalog,selected);
CREATE INDEX source_shadow_app_id_idx ON source_shadow_apps(tenant_id,source_id,(data->>'id')) WHERE catalog;
CREATE TABLE source_shadow_people (
 row_id bigint,slot bigint,role text,identifier text NOT NULL,PRIMARY KEY(row_id,slot,role,identifier),
 FOREIGN KEY(row_id,slot,role) REFERENCES source_shadow_apps(row_id,slot,role) ON DELETE CASCADE
);
CREATE INDEX source_shadow_people_identity_idx ON source_shadow_people(lower(identifier),row_id,slot,role);
INSERT INTO source_shadow_apps SELECT r.row_id,a.slot,a.role,r.source_id,r.tenant_id,a.selected,a.catalog,a.app-'Users'
 FROM source_records r CROSS JOIN LATERAL public.shadow_app_rows(r.source_id,r.data) a WHERE r.source_id IN ('defender_cloud_apps','shadow_ai') AND r.collection='Resources';
INSERT INTO source_shadow_people SELECT DISTINCT r.row_id,a.slot,a.role,btrim(u->>'userIdentifier')
 FROM source_records r CROSS JOIN LATERAL public.shadow_app_rows(r.source_id,r.data) a CROSS JOIN LATERAL jsonb_array_elements(coalesce(a.app->'Users','[]')) u
 WHERE r.source_id IN ('defender_cloud_apps','shadow_ai') AND r.collection='Resources' AND nullif(btrim(u->>'userIdentifier'),'') IS NOT NULL;
CREATE TRIGGER source_shadow_catalog AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('defender_cloud_apps','shadow_ai') AND NEW.collection='Resources') EXECUTE FUNCTION public.maintain_shadow_catalog();
CREATE INDEX source_endpoint_actor_idx ON source_endpoint_summaries(tenant_id,source_id,lower(data->>'AccountObjectId')) WHERE active;
CREATE INDEX source_endpoint_upn_idx ON source_endpoint_summaries(tenant_id,source_id,lower(data->>'AccountUpn')) WHERE active;
CREATE INDEX source_endpoint_directory_device_idx ON source_endpoint_summaries(tenant_id,source_id,lower(data->>'AadDeviceId')) WHERE active;
ANALYZE source_shadow_apps;
ANALYZE source_shadow_people;
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\msource_shadow_app_id_idx\M',quote_ident(t.prefix || '_source_shadow_app_id_idx'),'g'),'\msource_shadow_apps\M',quote_ident(t.prefix || '_source_shadow_apps'),'g'),'\msource_shadow_people\M',quote_ident(t.prefix || '_source_shadow_people'),'g'),'\msource_shadow_apps_scope_idx\M',quote_ident(t.prefix || '_source_shadow_apps_scope_idx'),'g'),'\msource_shadow_people_identity_idx\M',quote_ident(t.prefix || '_source_shadow_people_identity_idx'),'g'),'\msource_endpoint_actor_idx\M',quote_ident(t.prefix || '_source_endpoint_actor_idx'),'g'),'\msource_endpoint_upn_idx\M',quote_ident(t.prefix || '_source_endpoint_upn_idx'),'g'),'\msource_endpoint_directory_device_idx\M',quote_ident(t.prefix || '_source_endpoint_directory_device_idx'),'g'),'\msource_endpoint_summaries\M',quote_ident(t.prefix || '_source_endpoint_summaries'),'g'),'\msource_records\M',quote_ident(t.prefix || '_source_records'),'g');
  END IF;
 END LOOP;
END $migration$;
