-- Narrow AD rows and reverse membership are maintained at ingestion.
CREATE FUNCTION public.ad_browser_profile(body jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT body-'attributes'-'multi_value_attributes'-'members'-'primary_group_members'-'member_of'
 || jsonb_build_object('member_count',jsonb_array_length(coalesce(body->'members','[]')),
 'primary_member_count',jsonb_array_length(coalesce(body->'primary_group_members','[]')))
$fn$;
CREATE FUNCTION public.ad_field(body jsonb, name text) RETURNS text LANGUAGE sql IMMUTABLE AS $fn$
 SELECT btrim(value #>> '{}') FROM jsonb_each(CASE WHEN jsonb_typeof(body)='object' THEN body ELSE '{}' END) WHERE lower(key)=lower(name) ORDER BY key LIMIT 1
$fn$;
CREATE FUNCTION public.ad_bool(value jsonb) RETURNS boolean LANGUAGE sql IMMUTABLE AS $fn$
 SELECT CASE lower(value #>> '{}') WHEN 'true' THEN true WHEN '1' THEN true WHEN 'false' THEN false WHEN '0' THEN false END
$fn$;
CREATE FUNCTION public.ad_cloud_match(ad jsonb, candidates jsonb, loaded boolean) RETURNS jsonb LANGUAGE plpgsql IMMUTABLE AS $fn$
DECLARE ids text[]:='{}'; basis text[]:='{}'; r jsonb; id text; explicit text:=lower(btrim(coalesce(ad->>'entra_object_id',''))); matched jsonb; n integer; sid text; anchor text; BEGIN
 IF ad->>'kind' NOT IN ('user','group') THEN RETURN jsonb_build_object('status','not_applicable','basis','[]'::jsonb,'candidate_ids','[]'::jsonb,'entra_object_id',NULL); END IF;
 IF NOT loaded THEN RETURN jsonb_build_object('status','not_loaded','basis','[]'::jsonb,'candidate_ids','[]'::jsonb,'entra_object_id',NULL); END IF;
 IF explicit<>'' THEN ids:=array_append(ids,explicit);basis:=array_append(basis,'Explicit Entra object ID'); END IF;
 FOR r IN SELECT value FROM jsonb_array_elements(candidates) LOOP
  id:=r->>'id'; IF id IS NULL OR id='' THEN CONTINUE; END IF;
  IF coalesce(ad->>'sid','')<>'' AND lower(btrim(ad->>'sid'))=r->>'sid' THEN ids:=array_append(ids,id);basis:=array_append(basis,'On-premises SID'); END IF;
  IF coalesce(ad->>'source_anchor','')<>'' AND btrim(ad->>'source_anchor')=r->>'anchor' THEN ids:=array_append(ids,id);basis:=array_append(basis,'Source anchor'); END IF;
  IF coalesce(ad->>'upn','')<>'' AND lower(btrim(ad->>'upn'))=r->>'upn' THEN ids:=array_append(ids,id);basis:=array_append(basis,'UPN'); END IF;
 END LOOP;
 SELECT coalesce(array_agg(DISTINCT v ORDER BY v),'{}') INTO ids FROM unnest(ids) v;
 SELECT coalesce(array_agg(v ORDER BY CASE v WHEN 'Explicit Entra object ID' THEN 1 WHEN 'On-premises SID' THEN 2 WHEN 'Source anchor' THEN 3 ELSE 4 END),'{}') INTO basis FROM (SELECT DISTINCT unnest(basis) v) b;
 IF cardinality(ids)=0 THEN RETURN jsonb_build_object('status','unmatched','basis',basis,'candidate_ids',ids,'entra_object_id',NULL); END IF;
 IF cardinality(ids)>1 THEN RETURN jsonb_build_object('status','ambiguous','basis',basis,'candidate_ids',ids,'entra_object_id',NULL); END IF;
 SELECT count(*) INTO n FROM jsonb_array_elements(candidates) candidate_row WHERE candidate_row->>'id'=ids[1];
 IF n<>1 THEN RETURN jsonb_build_object('status',CASE WHEN n=0 THEN 'unmatched' ELSE 'ambiguous' END,'basis',basis,'candidate_ids',ids,'entra_object_id',NULL); END IF;
 SELECT value INTO matched FROM jsonb_array_elements(candidates) WHERE value->>'id'=ids[1];
 sid:=matched->>'sid';anchor:=matched->>'anchor';
 IF (sid<>'' AND coalesce(ad->>'sid','')<>'' AND sid<>lower(btrim(ad->>'sid'))) OR (anchor<>'' AND coalesce(ad->>'source_anchor','')<>'' AND anchor<>btrim(ad->>'source_anchor')) THEN
  RETURN jsonb_build_object('status','conflict','basis',basis,'candidate_ids',ids,'entra_object_id',NULL);
 END IF;
 RETURN jsonb_build_object('status',CASE WHEN basis=ARRAY['UPN'] THEN 'upn_match' ELSE 'matched' END,'basis',basis,'candidate_ids',ids,'entra_object_id',ids[1],'cloud',matched->'cloud');
END $fn$;
CREATE FUNCTION public.ad_cloud_profile(d jsonb,id text) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT jsonb_build_object('id',id,'sid',lower(coalesce(public.ad_field(d,'OnPremisesSecurityIdentifier'),'')),'anchor',coalesce(public.ad_field(d,'OnPremisesImmutableId'),''),'upn',lower(coalesce(public.ad_field(d,'UserPrincipalName'),'')),
 'cloud',jsonb_build_object('id',id,'display_name',coalesce(public.ad_field(d,'DisplayName'),''),'upn',coalesce(public.ad_field(d,'UserPrincipalName'),''),'on_premises_sync_enabled',public.ad_bool(to_jsonb(public.ad_field(d,'OnPremisesSyncEnabled'))),
 'is_cloud_managed',coalesce(public.ad_bool(to_jsonb(public.ad_field((public.ad_field(d,'OnPremisesSyncBehavior'))::jsonb,'IsCloudManaged'))),public.ad_bool(to_jsonb(public.ad_field(d,'IsCloudManaged')))),'last_sync_at',public.ad_field(d,'OnPremisesLastSyncDateTime')))
$fn$;
CREATE FUNCTION public.maintain_ad_browser() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('ad_query_records')); BEGIN
 IF TG_OP<>'INSERT' AND OLD.collection='Records' THEN
  EXECUTE format('DELETE FROM %I.%I WHERE storage=$1 AND record_key=$2',TG_TABLE_SCHEMA,p||'ad_browser_records') USING OLD.storage,OLD.record_key;
  EXECUTE format('DELETE FROM %I.%I WHERE storage=$1 AND record_key=$2',TG_TABLE_SCHEMA,p||'ad_membership_refs') USING OLD.storage,OLD.record_key;
 END IF;
 IF TG_OP='DELETE' OR NEW.collection<>'Records' THEN RETURN NULL; END IF;
 EXECUTE format('INSERT INTO %I.%I(storage,record_key,tenant_id,object_id,ordinal,data) VALUES($1,$2,$3,$4,$5,public.ad_browser_profile($6))',TG_TABLE_SCHEMA,p||'ad_browser_records') USING NEW.storage,NEW.record_key,NEW.tenant_id,NEW.object_id,NEW.ordinal,NEW.profile;
 EXECUTE format('INSERT INTO %I.%I(storage,record_key,tenant_id,member_dn,relation) SELECT $1,$2,$3,lower(btrim(value)),''direct'' FROM jsonb_array_elements_text(coalesce($4->''members'',''[]'')) UNION SELECT $1,$2,$3,lower(btrim(value)),''primary'' FROM jsonb_array_elements_text(coalesce($4->''primary_group_members'',''[]'')) UNION SELECT $1,$2,$3,lower(btrim(value)),''member_of'' FROM jsonb_array_elements_text(coalesce($4->''member_of'',''[]'')) ON CONFLICT DO NOTHING',TG_TABLE_SCHEMA,p||'ad_membership_refs') USING NEW.storage,NEW.record_key,NEW.tenant_id,NEW.profile;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.maintain_ad_cloud_identity() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_entity_profiles')); d jsonb; id text; BEGIN
 IF TG_OP<>'INSERT' THEN EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'ad_cloud_identities') USING OLD.row_id; END IF;
 IF TG_OP='DELETE' THEN RETURN NULL; END IF;
 IF NEW.retired_at IS NOT NULL OR NOT ((NEW.source_id='users' AND NEW.collection='Users') OR (NEW.source_id='groups' AND NEW.collection='Resources')) THEN RETURN NULL; END IF;
 d:=NEW.data;id:=coalesce(nullif(public.ad_field(d,'Id'),''),nullif(public.ad_field(d,'ResourceId'),''),public.ad_field(d,'GroupId'));
 IF id IS NULL OR id !~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN RETURN NULL; END IF;
 EXECUTE format('INSERT INTO %I.%I(row_id,source_id,tenant_id,object_id,sid,anchor,upn,data) VALUES($1,$2,$3,$4,lower(coalesce(public.ad_field($5,''OnPremisesSecurityIdentifier''),'''')),coalesce(public.ad_field($5,''OnPremisesImmutableId''),''''),lower(coalesce(public.ad_field($5,''UserPrincipalName''),'''')),public.ad_cloud_profile($5,$4))',TG_TABLE_SCHEMA,p||'ad_cloud_identities') USING NEW.row_id,NEW.source_id,NEW.tenant_id,lower(id),d;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.ad_observed_stage(m jsonb,s jsonb,i jsonb,e jsonb,it text,et text) RETURNS text LANGUAGE plpgsql IMMUTABLE AS $fn$
DECLARE identity boolean:=public.ad_bool(m#>'{cloud,is_cloud_managed}'); exchange boolean; mailbox boolean:=public.ad_bool(s->'mailbox_in_cloud'); observed timestamptz; BEGIN
 IF m->>'status'='not_applicable' THEN RETURN NULL; END IF;
 IF m->>'status' NOT IN ('matched','upn_match') THEN RETURN 'Unresolved Entra identity'; END IF;
 IF jsonb_typeof(s->'is_cloud_managed')='boolean' THEN identity:=public.ad_bool(s->'is_cloud_managed'); observed:=coalesce(s->>'entra_observed_at',s->>'observed_at')::timestamptz; END IF;
 IF i IS NOT NULL AND (observed IS NULL OR it::timestamptz>=observed) THEN identity:=public.ad_bool(i->'IsCloudManaged'); END IF;
 observed:=NULL;
 IF jsonb_typeof(s->'is_exchange_cloud_managed')='boolean' THEN exchange:=public.ad_bool(s->'is_exchange_cloud_managed');observed:=coalesce(s->>'exchange_observed_at',s->>'observed_at')::timestamptz; END IF;
 IF e IS NOT NULL AND (observed IS NULL OR et::timestamptz>=observed) THEN exchange:=public.ad_bool(e->'IsExchangeCloudManaged');mailbox:=coalesce(public.ad_bool(e->'MailboxInCloud'),mailbox); END IF;
 RETURN CASE WHEN identity THEN 'Identity authority observed in cloud' WHEN exchange AND public.ad_bool(s->'writeback_verified') THEN 'Exchange cloud managed; writeback verified' WHEN exchange THEN 'Exchange attributes cloud managed' WHEN mailbox THEN 'Cloud mailbox observed' WHEN public.ad_bool(m#>'{cloud,on_premises_sync_enabled}') THEN 'Directory synchronization observed' ELSE 'Entra match; transition unknown' END;
END $fn$;

CREATE TABLE ad_browser_records(storage text NOT NULL,record_key text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,ordinal bigint NOT NULL,data jsonb NOT NULL,PRIMARY KEY(storage,record_key));
CREATE INDEX ad_browser_identity_idx ON ad_browser_records(storage,tenant_id,object_id);
CREATE INDEX ad_browser_name_idx ON ad_browser_records(storage,tenant_id,lower(data->>'name'),object_id);
CREATE INDEX ad_browser_dn_idx ON ad_browser_records(storage,tenant_id,lower(data->>'dn'));
CREATE INDEX ad_browser_parent_idx ON ad_browser_records(storage,tenant_id,lower(data->>'parent_dn'));
CREATE TABLE ad_membership_refs(storage text NOT NULL,record_key text NOT NULL,tenant_id text NOT NULL,member_dn text NOT NULL,relation text NOT NULL,PRIMARY KEY(storage,record_key,member_dn,relation));
CREATE INDEX ad_membership_person_idx ON ad_membership_refs(storage,tenant_id,member_dn,record_key);
CREATE TABLE ad_cloud_identities(row_id bigint PRIMARY KEY,source_id text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,sid text NOT NULL,anchor text NOT NULL,upn text NOT NULL,data jsonb NOT NULL);
CREATE INDEX ad_cloud_object_idx ON ad_cloud_identities(tenant_id,source_id,object_id);
CREATE INDEX ad_cloud_sid_idx ON ad_cloud_identities(tenant_id,source_id,sid) WHERE sid<>'';
CREATE INDEX ad_cloud_anchor_idx ON ad_cloud_identities(tenant_id,source_id,anchor) WHERE anchor<>'';
CREATE INDEX ad_cloud_upn_idx ON ad_cloud_identities(tenant_id,source_id,upn) WHERE upn<>'';
CREATE INDEX ad_query_object_idx ON ad_query_records(storage,tenant_id,collection,object_id);
INSERT INTO ad_browser_records SELECT storage,record_key,tenant_id,object_id,ordinal,public.ad_browser_profile(profile) FROM ad_query_records WHERE collection='Records';
INSERT INTO ad_membership_refs SELECT storage,record_key,tenant_id,lower(btrim(value)),'direct' FROM ad_query_records CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(profile->'members','[]')) WHERE collection='Records'
 UNION SELECT storage,record_key,tenant_id,lower(btrim(value)),'primary' FROM ad_query_records CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(profile->'primary_group_members','[]')) WHERE collection='Records' UNION SELECT storage,record_key,tenant_id,lower(btrim(value)),'member_of' FROM ad_query_records CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(profile->'member_of','[]')) WHERE collection='Records' ON CONFLICT DO NOTHING;
INSERT INTO ad_cloud_identities SELECT row_id,source_id,tenant_id,lower(id),lower(coalesce(public.ad_field(data,'OnPremisesSecurityIdentifier'),'')),coalesce(public.ad_field(data,'OnPremisesImmutableId'),''),lower(coalesce(public.ad_field(data,'UserPrincipalName'),'')),public.ad_cloud_profile(data,lower(id)) FROM source_entity_profiles
 CROSS JOIN LATERAL (SELECT coalesce(nullif(public.ad_field(data,'Id'),''),nullif(public.ad_field(data,'ResourceId'),''),public.ad_field(data,'GroupId')) id) k
 WHERE retired_at IS NULL AND ((source_id='users' AND collection='Users') OR (source_id='groups' AND collection='Resources')) AND id ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$';
CREATE TRIGGER ad_browser AFTER INSERT OR UPDATE OR DELETE ON ad_query_records FOR EACH ROW EXECUTE FUNCTION public.maintain_ad_browser();
CREATE TRIGGER ad_cloud_identity AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_ad_cloud_identity();
ANALYZE ad_browser_records; ANALYZE ad_membership_refs; ANALYZE ad_cloud_identities;

DO $migration$ DECLARE t record; ddl text := $schema$CREATE TABLE ad_browser_records(storage text NOT NULL,record_key text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,ordinal bigint NOT NULL,data jsonb NOT NULL,PRIMARY KEY(storage,record_key));
CREATE INDEX ad_browser_identity_idx ON ad_browser_records(storage,tenant_id,object_id);
CREATE INDEX ad_browser_name_idx ON ad_browser_records(storage,tenant_id,lower(data->>'name'),object_id);
CREATE INDEX ad_browser_dn_idx ON ad_browser_records(storage,tenant_id,lower(data->>'dn'));
CREATE INDEX ad_browser_parent_idx ON ad_browser_records(storage,tenant_id,lower(data->>'parent_dn'));
CREATE TABLE ad_membership_refs(storage text NOT NULL,record_key text NOT NULL,tenant_id text NOT NULL,member_dn text NOT NULL,relation text NOT NULL,PRIMARY KEY(storage,record_key,member_dn,relation));
CREATE INDEX ad_membership_person_idx ON ad_membership_refs(storage,tenant_id,member_dn,record_key);
CREATE TABLE ad_cloud_identities(row_id bigint PRIMARY KEY,source_id text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,sid text NOT NULL,anchor text NOT NULL,upn text NOT NULL,data jsonb NOT NULL);
CREATE INDEX ad_cloud_object_idx ON ad_cloud_identities(tenant_id,source_id,object_id);
CREATE INDEX ad_cloud_sid_idx ON ad_cloud_identities(tenant_id,source_id,sid) WHERE sid<>'';
CREATE INDEX ad_cloud_anchor_idx ON ad_cloud_identities(tenant_id,source_id,anchor) WHERE anchor<>'';
CREATE INDEX ad_cloud_upn_idx ON ad_cloud_identities(tenant_id,source_id,upn) WHERE upn<>'';
CREATE INDEX ad_query_object_idx ON ad_query_records(storage,tenant_id,collection,object_id);
INSERT INTO ad_browser_records SELECT storage,record_key,tenant_id,object_id,ordinal,public.ad_browser_profile(profile) FROM ad_query_records WHERE collection='Records';
INSERT INTO ad_membership_refs SELECT storage,record_key,tenant_id,lower(btrim(value)),'direct' FROM ad_query_records CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(profile->'members','[]')) WHERE collection='Records'
 UNION SELECT storage,record_key,tenant_id,lower(btrim(value)),'primary' FROM ad_query_records CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(profile->'primary_group_members','[]')) WHERE collection='Records' UNION SELECT storage,record_key,tenant_id,lower(btrim(value)),'member_of' FROM ad_query_records CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(profile->'member_of','[]')) WHERE collection='Records' ON CONFLICT DO NOTHING;
INSERT INTO ad_cloud_identities SELECT row_id,source_id,tenant_id,lower(id),lower(coalesce(public.ad_field(data,'OnPremisesSecurityIdentifier'),'')),coalesce(public.ad_field(data,'OnPremisesImmutableId'),''),lower(coalesce(public.ad_field(data,'UserPrincipalName'),'')),public.ad_cloud_profile(data,lower(id)) FROM source_entity_profiles
 CROSS JOIN LATERAL (SELECT coalesce(nullif(public.ad_field(data,'Id'),''),nullif(public.ad_field(data,'ResourceId'),''),public.ad_field(data,'GroupId')) id) k
 WHERE retired_at IS NULL AND ((source_id='users' AND collection='Users') OR (source_id='groups' AND collection='Resources')) AND id ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$';
CREATE TRIGGER ad_browser AFTER INSERT OR UPDATE OR DELETE ON ad_query_records FOR EACH ROW EXECUTE FUNCTION public.maintain_ad_browser();
CREATE TRIGGER ad_cloud_identity AFTER INSERT OR UPDATE OR DELETE ON source_entity_profiles FOR EACH ROW EXECUTE FUNCTION public.maintain_ad_cloud_identity();
ANALYZE ad_browser_records; ANALYZE ad_membership_refs; ANALYZE ad_cloud_identities;
$schema$; BEGIN
 FOR t IN SELECT lower(code) AS prefix FROM platform_tenants LOOP
  IF to_regclass(format('public.%I',t.prefix || '_source_records')) IS NOT NULL THEN
   EXECUTE regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(ddl,'\mad_browser_records\M',quote_ident(t.prefix || '_ad_browser_records'),'g'),'\mad_membership_refs\M',quote_ident(t.prefix || '_ad_membership_refs'),'g'),'\mad_cloud_identities\M',quote_ident(t.prefix || '_ad_cloud_identities'),'g'),'\mad_browser_identity_idx\M',quote_ident(t.prefix || '_ad_browser_identity_idx'),'g'),'\mad_browser_name_idx\M',quote_ident(t.prefix || '_ad_browser_name_idx'),'g'),'\mad_browser_dn_idx\M',quote_ident(t.prefix || '_ad_browser_dn_idx'),'g'),'\mad_browser_parent_idx\M',quote_ident(t.prefix || '_ad_browser_parent_idx'),'g'),'\mad_membership_person_idx\M',quote_ident(t.prefix || '_ad_membership_person_idx'),'g'),'\mad_cloud_object_idx\M',quote_ident(t.prefix || '_ad_cloud_object_idx'),'g'),'\mad_cloud_sid_idx\M',quote_ident(t.prefix || '_ad_cloud_sid_idx'),'g'),'\mad_cloud_anchor_idx\M',quote_ident(t.prefix || '_ad_cloud_anchor_idx'),'g'),'\mad_cloud_upn_idx\M',quote_ident(t.prefix || '_ad_cloud_upn_idx'),'g'),'\mad_query_object_idx\M',quote_ident(t.prefix || '_ad_query_object_idx'),'g'),'\mad_query_records\M',quote_ident(t.prefix || '_ad_query_records'),'g'),'\msource_entity_profiles\M',quote_ident(t.prefix || '_source_entity_profiles'),'g');
  END IF;
 END LOOP;
END $migration$;
