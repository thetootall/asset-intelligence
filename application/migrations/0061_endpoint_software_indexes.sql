-- Each source change resolves only its installation identity. Release counters
-- adjust references, and the preferred metadata uses an indexed first-row seek.
CREATE FUNCTION public.refresh_endpoint_installation(sch text,p text,t text,k text) RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE body jsonb; BEGIN
 IF k IS NULL THEN RETURN; END IF;
 PERFORM pg_advisory_xact_lock(hashtextextended(sch||p||t||k,961));
 EXECUTE format('SELECT data FROM (
 SELECT r.data||jsonb_build_object(''id'',r.data->>''release_id'',''installation_id'',r.data->>''id'',''device_id'',l.endpoint_id,''device_name'',e.data->>''name'') data
 FROM %I.%I r JOIN %I.%I l ON l.tenant_id=r.tenant_id AND l.source_id=r.source_id AND l.inventory_id=r.parent_id JOIN %I.%I e ON e.tenant_id=l.tenant_id AND e.endpoint_id=l.endpoint_id
 WHERE r.retired_at IS NULL AND r.collection=''SoftwareInstallations'' AND r.tenant_id=$1 AND r.data->>''id''=$2
 UNION ALL
 SELECT s.data||jsonb_build_object(''device_id'',l.endpoint_id,''device_name'',e.data->>''name'')
 FROM %I.%I s JOIN %I.%I l ON l.row_id=s.row_id JOIN %I.%I e ON e.tenant_id=l.tenant_id AND e.endpoint_id=l.endpoint_id
 WHERE l.tenant_id=$1 AND s.data->>''installation_id''=$2 AND NOT EXISTS(SELECT 1 FROM %I.%I c WHERE c.source_id=l.source_id AND c.name=''SoftwareInstallations'')
 ) candidates ORDER BY data::text LIMIT 1',sch,p||'source_entity_profiles',sch,p||'endpoint_inventory_links',sch,p||'endpoint_device_index',sch,p||'source_legacy_software',sch,p||'endpoint_inventory_links',sch,p||'endpoint_device_index',sch,p||'source_collections') INTO body USING t,k;
 IF body IS NULL THEN
  EXECUTE format('DELETE FROM %I.%I WHERE tenant_id=$1 AND installation_id=$2',sch,p||'endpoint_installations') USING t,k;
 ELSE
  EXECUTE format('INSERT INTO %I.%I AS x(tenant_id,installation_id,release_id,device_id,inventory_id,source_id,priority,data) VALUES($1,$2,$3->>''id'',$3->>''device_id'',$3->>''inventory_id'',$3->>''source'',coalesce(($3->>''source_priority'')::int,2),$3) ON CONFLICT(tenant_id,installation_id) DO UPDATE SET release_id=EXCLUDED.release_id,device_id=EXCLUDED.device_id,inventory_id=EXCLUDED.inventory_id,source_id=EXCLUDED.source_id,priority=EXCLUDED.priority,data=EXCLUDED.data WHERE x.data IS DISTINCT FROM EXCLUDED.data',sch,p||'endpoint_installations') USING t,k,body;
 END IF;
END $fn$;
CREATE FUNCTION public.maintain_endpoint_release() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('endpoint_installations'));old_k text;new_k text;r record;ref record;delta bigint;n bigint;devices_delta bigint;body jsonb;sources text; BEGIN
 IF TG_OP<>'INSERT' THEN old_k:=OLD.release_id; END IF;
 IF TG_OP<>'DELETE' THEN new_k:=NEW.release_id; END IF;
 FOR r IN SELECT DISTINCT k FROM unnest(ARRAY[old_k,new_k]) k WHERE k IS NOT NULL ORDER BY k LOOP
  PERFORM pg_advisory_xact_lock(hashtextextended(TG_TABLE_SCHEMA||p||r.k,962));
 END LOOP;
 FOR r IN SELECT DISTINCT k FROM unnest(ARRAY[old_k,new_k]) k WHERE k IS NOT NULL ORDER BY k LOOP
  devices_delta:=0;
  FOR ref IN SELECT category,value,sum(d)::bigint d FROM (
   SELECT 'device' category,OLD.tenant_id||':'||OLD.device_id value,-1 d WHERE TG_OP<>'INSERT' AND old_k=r.k
   UNION ALL SELECT 'source',OLD.source_id,-1 WHERE TG_OP<>'INSERT' AND old_k=r.k
   UNION ALL SELECT 'device',NEW.tenant_id||':'||NEW.device_id,1 WHERE TG_OP<>'DELETE' AND new_k=r.k
   UNION ALL SELECT 'source',NEW.source_id,1 WHERE TG_OP<>'DELETE' AND new_k=r.k
  ) changes GROUP BY category,value HAVING sum(d)<>0 ORDER BY category,value LOOP
   delta:=ref.d;
   IF delta>0 THEN
    EXECUTE format('INSERT INTO %I.%I AS x(release_id,category,value,n) VALUES($1,$2,$3,$4) ON CONFLICT(release_id,category,value) DO UPDATE SET n=x.n+EXCLUDED.n RETURNING n',TG_TABLE_SCHEMA,p||'endpoint_release_refs') INTO n USING r.k,ref.category,ref.value,delta;
    IF ref.category='device' AND n=delta THEN devices_delta:=devices_delta+1; END IF;
   ELSE
    EXECUTE format('SELECT n FROM %I.%I WHERE release_id=$1 AND category=$2 AND value=$3',TG_TABLE_SCHEMA,p||'endpoint_release_refs') INTO n USING r.k,ref.category,ref.value;
    IF n+delta=0 THEN
     EXECUTE format('DELETE FROM %I.%I WHERE release_id=$1 AND category=$2 AND value=$3',TG_TABLE_SCHEMA,p||'endpoint_release_refs') USING r.k,ref.category,ref.value;
     IF ref.category='device' THEN devices_delta:=devices_delta-1; END IF;
    ELSE
     EXECUTE format('UPDATE %I.%I SET n=n+$4 WHERE release_id=$1 AND category=$2 AND value=$3',TG_TABLE_SCHEMA,p||'endpoint_release_refs') USING r.k,ref.category,ref.value,delta;
    END IF;
   END IF;
  END LOOP;
  EXECUTE format('SELECT data FROM %I.%I WHERE release_id=$1 ORDER BY priority,source_id,installation_id LIMIT 1',TG_TABLE_SCHEMA,p||'endpoint_installations') INTO body USING r.k;
  IF body IS NULL THEN
   EXECUTE format('DELETE FROM %I.%I WHERE release_id=$1',TG_TABLE_SCHEMA,p||'endpoint_releases') USING r.k;
  ELSE
   EXECUTE format('SELECT string_agg(value,'', '' ORDER BY value) FROM %I.%I WHERE release_id=$1 AND category=''source''',TG_TABLE_SCHEMA,p||'endpoint_release_refs') INTO sources USING r.k;
   body:=body-ARRAY['installation_id','inventory_id','device_id','device_name','identity_basis'];
   EXECUTE format('INSERT INTO %I.%I AS x(release_id,devices,data) VALUES($1,$2,$3||jsonb_build_object(''devices'',$2,''sources'',$4)) ON CONFLICT(release_id) DO UPDATE SET devices=x.devices+$2,data=$3||jsonb_build_object(''devices'',x.devices+$2,''sources'',$4)',TG_TABLE_SCHEMA,p||'endpoint_releases') USING r.k,devices_delta,body,sources;
  END IF;
 END LOOP;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.maintain_endpoint_software_entity() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_entity_profiles'));r record; BEGIN
 FOR r IN SELECT DISTINCT t,k FROM (
 SELECT OLD.tenant_id t,OLD.data->>'id' k WHERE TG_OP<>'INSERT' AND OLD.collection='SoftwareInstallations'
 UNION ALL SELECT NEW.tenant_id,NEW.data->>'id' WHERE TG_OP<>'DELETE' AND NEW.collection='SoftwareInstallations'
 ) changes WHERE k IS NOT NULL ORDER BY t,k LOOP
  PERFORM public.refresh_endpoint_installation(TG_TABLE_SCHEMA,p,r.t,r.k);
 END LOOP;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.maintain_endpoint_software_legacy() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_legacy_software'));r record;t text; BEGIN
 FOR r IN SELECT DISTINCT row_id,k FROM (
 SELECT OLD.row_id,OLD.data->>'installation_id' k WHERE TG_OP<>'INSERT'
 UNION ALL SELECT NEW.row_id,NEW.data->>'installation_id' WHERE TG_OP<>'DELETE'
 ) changes WHERE k IS NOT NULL ORDER BY row_id,k LOOP
  EXECUTE format('SELECT tenant_id FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_device_profiles') INTO t USING r.row_id;
  IF t IS NOT NULL THEN PERFORM public.refresh_endpoint_installation(TG_TABLE_SCHEMA,p,t,r.k); END IF;
 END LOOP;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.refresh_endpoint_inventory_software(sch text,p text,t text,source text,inventory text,row_key bigint) RETURNS void LANGUAGE plpgsql AS $fn$
DECLARE r record; BEGIN
 FOR r IN EXECUTE format('SELECT data->>''id'' k FROM %I.%I WHERE tenant_id=$1 AND source_id=$2 AND parent_id=$3 AND collection=''SoftwareInstallations'' AND retired_at IS NULL
 UNION SELECT data->>''installation_id'' FROM %I.%I WHERE row_id=$4
 UNION SELECT installation_id FROM %I.%I WHERE tenant_id=$1 AND source_id=$2 AND inventory_id=$3 ORDER BY 1',sch,p||'source_entity_profiles',sch,p||'source_legacy_software',sch,p||'endpoint_installations') USING t,source,inventory,row_key LOOP
  PERFORM public.refresh_endpoint_installation(sch,p,t,r.k);
 END LOOP;
END $fn$;
CREATE FUNCTION public.maintain_endpoint_software_link() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('endpoint_inventory_links'));r record; BEGIN
 FOR r IN SELECT DISTINCT t,s,i,n FROM (
 SELECT OLD.tenant_id t,OLD.source_id s,OLD.inventory_id i,OLD.row_id n WHERE TG_OP<>'INSERT'
 UNION ALL SELECT NEW.tenant_id,NEW.source_id,NEW.inventory_id,NEW.row_id WHERE TG_OP<>'DELETE'
 ) changes ORDER BY t,s,i,n LOOP
  PERFORM public.refresh_endpoint_inventory_software(TG_TABLE_SCHEMA,p,r.t,r.s,r.i,r.n);
 END LOOP;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.maintain_endpoint_software_collection() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_collections'));source text;kind text;r record; BEGIN
 IF TG_OP='DELETE' THEN source:=OLD.source_id;kind:=OLD.name; ELSE source:=NEW.source_id;kind:=NEW.name; END IF;
 IF kind<>'SoftwareInstallations' THEN RETURN NULL; END IF;
 FOR r IN EXECUTE format('SELECT DISTINCT l.tenant_id,s.data->>''installation_id'' k FROM %I.%I s JOIN %I.%I l ON l.row_id=s.row_id WHERE l.source_id=$1 ORDER BY 1,2',TG_TABLE_SCHEMA,p||'source_legacy_software',TG_TABLE_SCHEMA,p||'endpoint_inventory_links') USING source LOOP
  PERFORM public.refresh_endpoint_installation(TG_TABLE_SCHEMA,p,r.tenant_id,r.k);
 END LOOP;
 RETURN NULL;
END $fn$;

CREATE FUNCTION public.maintain_endpoint_software_device() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('endpoint_device_index'));r record; BEGIN
 FOR r IN EXECUTE format('SELECT * FROM %I.%I WHERE tenant_id=$1 AND endpoint_id=$2 ORDER BY source_id,inventory_id',TG_TABLE_SCHEMA,p||'endpoint_inventory_links') USING NEW.tenant_id,NEW.endpoint_id LOOP
  PERFORM public.refresh_endpoint_inventory_software(TG_TABLE_SCHEMA,p,r.tenant_id,r.source_id,r.inventory_id,r.row_id);
 END LOOP;
 RETURN NULL;
END $fn$;

CREATE TABLE endpoint_installations(tenant_id text NOT NULL,installation_id text NOT NULL,release_id text NOT NULL,device_id text NOT NULL,inventory_id text NOT NULL,source_id text NOT NULL,priority integer NOT NULL,data jsonb NOT NULL,PRIMARY KEY(tenant_id,installation_id));
CREATE INDEX endpoint_installation_release_idx ON endpoint_installations(release_id,priority,source_id,installation_id);
CREATE INDEX endpoint_installation_device_idx ON endpoint_installations(device_id,installation_id);
CREATE INDEX endpoint_installation_inventory_idx ON endpoint_installations(tenant_id,source_id,inventory_id);
CREATE INDEX endpoint_installation_name_idx ON endpoint_installations(lower(data->>'name'),installation_id);
CREATE TABLE endpoint_release_refs(release_id text NOT NULL,category text NOT NULL,value text NOT NULL,n bigint NOT NULL CHECK(n>0),PRIMARY KEY(release_id,category,value));
CREATE TABLE endpoint_releases(release_id text PRIMARY KEY,devices bigint NOT NULL,data jsonb NOT NULL);
CREATE INDEX endpoint_release_name_idx ON endpoint_releases(lower(data->>'name'),release_id);
CREATE INDEX source_entity_installation_key_idx ON source_entity_profiles(tenant_id,(data->>'id')) WHERE collection='SoftwareInstallations' AND retired_at IS NULL;
CREATE INDEX source_legacy_installation_key_idx ON source_legacy_software((data->>'installation_id'),row_id);
CREATE TRIGGER endpoint_software_entity AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_entity();
CREATE TRIGGER endpoint_software_legacy AFTER INSERT OR UPDATE OR DELETE ON source_legacy_software FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_legacy();
CREATE TRIGGER endpoint_software_link AFTER INSERT OR UPDATE OR DELETE ON endpoint_inventory_links FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_link();
CREATE TRIGGER endpoint_software_collection AFTER INSERT OR DELETE ON source_collections FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_collection();
CREATE TRIGGER endpoint_software_device AFTER INSERT OR UPDATE ON endpoint_device_index FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_device();
-- Seed the new tables in bulk. Per-installation transaction advisory locks
-- would accumulate across the whole migration and exhaust PostgreSQL lock memory.
-- Create the rollup trigger after seeding; ordinary publication keeps its locks.
WITH candidates AS (
 SELECT r.tenant_id,r.data->>'id' installation_id,
 r.data||jsonb_build_object('id',r.data->>'release_id','installation_id',r.data->>'id','device_id',l.endpoint_id,'device_name',e.data->>'name') data
 FROM source_entity_profiles r JOIN endpoint_inventory_links l ON l.tenant_id=r.tenant_id AND l.source_id=r.source_id AND l.inventory_id=r.parent_id
 JOIN endpoint_device_index e ON e.tenant_id=l.tenant_id AND e.endpoint_id=l.endpoint_id
 WHERE r.retired_at IS NULL AND r.collection='SoftwareInstallations' AND r.data->>'id' IS NOT NULL
 UNION ALL
 SELECT l.tenant_id,s.data->>'installation_id',s.data||jsonb_build_object('device_id',l.endpoint_id,'device_name',e.data->>'name')
 FROM source_legacy_software s JOIN endpoint_inventory_links l ON l.row_id=s.row_id
 JOIN endpoint_device_index e ON e.tenant_id=l.tenant_id AND e.endpoint_id=l.endpoint_id
 WHERE s.data->>'installation_id' IS NOT NULL AND NOT EXISTS(SELECT 1 FROM source_collections c WHERE c.source_id=l.source_id AND c.name='SoftwareInstallations')
), chosen AS (
 SELECT DISTINCT ON(tenant_id,installation_id) tenant_id,installation_id,data FROM candidates ORDER BY tenant_id,installation_id,data::text
)
INSERT INTO endpoint_installations(tenant_id,installation_id,release_id,device_id,inventory_id,source_id,priority,data)
 SELECT tenant_id,installation_id,data->>'id',data->>'device_id',data->>'inventory_id',data->>'source',coalesce((data->>'source_priority')::int,2),data FROM chosen;
INSERT INTO endpoint_release_refs(release_id,category,value,n)
 SELECT release_id,'device',tenant_id||':'||device_id,count(*) FROM endpoint_installations GROUP BY release_id,tenant_id||':'||device_id
 UNION ALL SELECT release_id,'source',source_id,count(*) FROM endpoint_installations GROUP BY release_id,source_id;
WITH preferred AS (
 SELECT DISTINCT ON(release_id) release_id,data FROM endpoint_installations ORDER BY release_id,priority,source_id,installation_id
), counts AS (
 SELECT release_id,count(*) FILTER(WHERE category='device') devices,
 string_agg(value,', ' ORDER BY value) FILTER(WHERE category='source') sources FROM endpoint_release_refs GROUP BY release_id
)
INSERT INTO endpoint_releases(release_id,devices,data)
 SELECT p.release_id,c.devices,(p.data-ARRAY['installation_id','inventory_id','device_id','device_name','identity_basis'])||jsonb_build_object('devices',c.devices,'sources',c.sources)
 FROM preferred p JOIN counts c USING(release_id);
CREATE TRIGGER endpoint_software_rollup AFTER INSERT OR UPDATE OR DELETE ON endpoint_installations FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_release();
ANALYZE endpoint_installations; ANALYZE endpoint_releases;

DO $migration$ DECLARE t record; ddl text := $schema$CREATE TABLE endpoint_installations(tenant_id text NOT NULL,installation_id text NOT NULL,release_id text NOT NULL,device_id text NOT NULL,inventory_id text NOT NULL,source_id text NOT NULL,priority integer NOT NULL,data jsonb NOT NULL,PRIMARY KEY(tenant_id,installation_id));
CREATE INDEX endpoint_installation_release_idx ON endpoint_installations(release_id,priority,source_id,installation_id);
CREATE INDEX endpoint_installation_device_idx ON endpoint_installations(device_id,installation_id);
CREATE INDEX endpoint_installation_inventory_idx ON endpoint_installations(tenant_id,source_id,inventory_id);
CREATE INDEX endpoint_installation_name_idx ON endpoint_installations(lower(data->>'name'),installation_id);
CREATE TABLE endpoint_release_refs(release_id text NOT NULL,category text NOT NULL,value text NOT NULL,n bigint NOT NULL CHECK(n>0),PRIMARY KEY(release_id,category,value));
CREATE TABLE endpoint_releases(release_id text PRIMARY KEY,devices bigint NOT NULL,data jsonb NOT NULL);
CREATE INDEX endpoint_release_name_idx ON endpoint_releases(lower(data->>'name'),release_id);
CREATE INDEX source_entity_installation_key_idx ON source_entity_profiles(tenant_id,(data->>'id')) WHERE collection='SoftwareInstallations' AND retired_at IS NULL;
CREATE INDEX source_legacy_installation_key_idx ON source_legacy_software((data->>'installation_id'),row_id);
CREATE TRIGGER endpoint_software_entity AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_entity();
CREATE TRIGGER endpoint_software_legacy AFTER INSERT OR UPDATE OR DELETE ON source_legacy_software FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_legacy();
CREATE TRIGGER endpoint_software_link AFTER INSERT OR UPDATE OR DELETE ON endpoint_inventory_links FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_link();
CREATE TRIGGER endpoint_software_collection AFTER INSERT OR DELETE ON source_collections FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_collection();
CREATE TRIGGER endpoint_software_device AFTER INSERT OR UPDATE ON endpoint_device_index FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_software_device();
-- Seed the new tables in bulk. Per-installation transaction advisory locks
-- would accumulate across the whole migration and exhaust PostgreSQL lock memory.
-- Create the rollup trigger after seeding; ordinary publication keeps its locks.
WITH candidates AS (
 SELECT r.tenant_id,r.data->>'id' installation_id,
 r.data||jsonb_build_object('id',r.data->>'release_id','installation_id',r.data->>'id','device_id',l.endpoint_id,'device_name',e.data->>'name') data
 FROM source_entity_profiles r JOIN endpoint_inventory_links l ON l.tenant_id=r.tenant_id AND l.source_id=r.source_id AND l.inventory_id=r.parent_id
 JOIN endpoint_device_index e ON e.tenant_id=l.tenant_id AND e.endpoint_id=l.endpoint_id
 WHERE r.retired_at IS NULL AND r.collection='SoftwareInstallations' AND r.data->>'id' IS NOT NULL
 UNION ALL
 SELECT l.tenant_id,s.data->>'installation_id',s.data||jsonb_build_object('device_id',l.endpoint_id,'device_name',e.data->>'name')
 FROM source_legacy_software s JOIN endpoint_inventory_links l ON l.row_id=s.row_id
 JOIN endpoint_device_index e ON e.tenant_id=l.tenant_id AND e.endpoint_id=l.endpoint_id
 WHERE s.data->>'installation_id' IS NOT NULL AND NOT EXISTS(SELECT 1 FROM source_collections c WHERE c.source_id=l.source_id AND c.name='SoftwareInstallations')
), chosen AS (
 SELECT DISTINCT ON(tenant_id,installation_id) tenant_id,installation_id,data FROM candidates ORDER BY tenant_id,installation_id,data::text
)
INSERT INTO endpoint_installations(tenant_id,installation_id,release_id,device_id,inventory_id,source_id,priority,data)
 SELECT tenant_id,installation_id,data->>'id',data->>'device_id',data->>'inventory_id',data->>'source',coalesce((data->>'source_priority')::int,2),data FROM chosen;
INSERT INTO endpoint_release_refs(release_id,category,value,n)
 SELECT release_id,'device',tenant_id||':'||device_id,count(*) FROM endpoint_installations GROUP BY release_id,tenant_id||':'||device_id
 UNION ALL SELECT release_id,'source',source_id,count(*) FROM endpoint_installations GROUP BY release_id,source_id;
WITH preferred AS (
 SELECT DISTINCT ON(release_id) release_id,data FROM endpoint_installations ORDER BY release_id,priority,source_id,installation_id
), counts AS (
 SELECT release_id,count(*) FILTER(WHERE category='device') devices,
 string_agg(value,', ' ORDER BY value) FILTER(WHERE category='source') sources FROM endpoint_release_refs GROUP BY release_id
)
INSERT INTO endpoint_releases(release_id,devices,data)
 SELECT p.release_id,c.devices,(p.data-ARRAY['installation_id','inventory_id','device_id','device_name','identity_basis'])||jsonb_build_object('devices',c.devices,'sources',c.sources)
 FROM preferred p JOIN counts c USING(release_id);
CREATE TRIGGER endpoint_software_rollup AFTER INSERT OR UPDATE OR DELETE ON endpoint_installations FOR EACH ROW EXECUTE FUNCTION public.maintain_endpoint_release();
ANALYZE endpoint_installations; ANALYZE endpoint_releases;
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\mendpoint_installations\M',quote_ident(t.prefix || '_endpoint_installations'),'g'),'\mendpoint_installation_release_idx\M',quote_ident(t.prefix || '_endpoint_installation_release_idx'),'g'),'\mendpoint_installation_device_idx\M',quote_ident(t.prefix || '_endpoint_installation_device_idx'),'g'),'\mendpoint_installation_inventory_idx\M',quote_ident(t.prefix || '_endpoint_installation_inventory_idx'),'g'),'\mendpoint_installation_name_idx\M',quote_ident(t.prefix || '_endpoint_installation_name_idx'),'g'),'\mendpoint_release_refs\M',quote_ident(t.prefix || '_endpoint_release_refs'),'g'),'\mendpoint_releases\M',quote_ident(t.prefix || '_endpoint_releases'),'g'),'\mendpoint_release_name_idx\M',quote_ident(t.prefix || '_endpoint_release_name_idx'),'g'),'\msource_entity_installation_key_idx\M',quote_ident(t.prefix || '_source_entity_installation_key_idx'),'g'),'\msource_legacy_installation_key_idx\M',quote_ident(t.prefix || '_source_legacy_installation_key_idx'),'g'),'\msource_entity_profiles\M',quote_ident(t.prefix || '_source_entity_profiles'),'g'),'\msource_legacy_software\M',quote_ident(t.prefix || '_source_legacy_software'),'g'),'\msource_device_profiles\M',quote_ident(t.prefix || '_source_device_profiles'),'g'),'\msource_collections\M',quote_ident(t.prefix || '_source_collections'),'g'),'\mendpoint_inventory_links\M',quote_ident(t.prefix || '_endpoint_inventory_links'),'g'),'\mendpoint_device_index\M',quote_ident(t.prefix || '_endpoint_device_index'),'g');
  END IF;
 END LOOP;
END $migration$;
