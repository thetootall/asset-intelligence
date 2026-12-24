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
