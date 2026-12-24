-- Flat, current application fields used for selection; detail JSON is fetched only after paging.
CREATE FUNCTION public.application_fields(source text,body jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $fn$
 SELECT CASE source
 WHEN 'enterprise' THEN jsonb_build_object('display_name',body->'DisplayName','app_id',body->'AppId',
  'enabled',body->'AccountEnabled','publisher',body->'PublisherName','sso_mode',body->'PreferredSingleSignOnMode',
  'owner_count',body->'OwnerCount','certificate_earliest_expiry',body->'SamlCertificateEarliestExpiryDateTime',
  'microsoft_first_party',coalesce(lower(body->>'PublisherName') LIKE '%microsoft%',false) OR body->>'AppOwnerOrganizationId'='f8cdef31-a31e-4b4a-93e4-5f571e91255a',
  'owner_search',coalesce((SELECT string_agg(o->>'DisplayName',' ') FROM jsonb_array_elements(coalesce(body->'Owners','[]')) o),''))
 WHEN 'provisioning' THEN jsonb_build_object('effective_user_assignments',body#>'{Provisioning,UserDataEnrichment,EffectiveUserAssignmentCount}',
  'provisioning_status',body#>'{Provisioning,Status}','provisioning_enabled',body#>'{Provisioning,HasProvisioningJob}',
  'provisioning_job_count',body#>'{Provisioning,JobCount}')
 ELSE '{}'::jsonb END
$fn$;
CREATE FUNCTION public.maintain_application_fields() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('source_entity_profiles')); BEGIN
 IF (TG_OP='DELETE' OR NEW.source_id NOT IN ('enterprise','provisioning','access') OR NEW.collection NOT IN ('Resources','Records'))
 AND (TG_OP='INSERT' OR OLD.source_id NOT IN ('enterprise','provisioning','access') OR OLD.collection NOT IN ('Resources','Records')) THEN RETURN NULL; END IF;
 IF TG_OP<>'INSERT' THEN
  EXECUTE format('DELETE FROM %I.%I WHERE row_id=$1',TG_TABLE_SCHEMA,p||'source_application_fields') USING OLD.row_id;
 END IF;
 IF TG_OP<>'DELETE' AND NEW.retired_at IS NULL AND NEW.source_id IN ('enterprise','provisioning','access')
 AND ((NEW.source_id IN ('enterprise','provisioning') AND NEW.collection='Resources') OR (NEW.source_id='access' AND NEW.collection='Records')) THEN
  EXECUTE format('INSERT INTO %I.%I VALUES($1,$2,$3,$4,$5)',TG_TABLE_SCHEMA,p||'source_application_fields')
   USING NEW.row_id,NEW.source_id,NEW.tenant_id,NEW.object_id,public.application_fields(NEW.source_id,NEW.data);
 END IF;
 RETURN NULL;
END $fn$;
CREATE FUNCTION public.asset_application_edges(source jsonb,management jsonb)
 RETURNS TABLE(tenant_id text,service_principal_id text,name text,mapping_status text) LANGUAGE sql IMMUTABLE AS $fn$
 SELECT DISTINCT lower(source->>'tenant'),lower(id),coalesce(nullif(management->>'name',''),source->>'name',''),
 CASE WHEN management->>'mapping_status'='Accepted' THEN 'Accepted' ELSE 'Candidate' END
 FROM jsonb_array_elements_text(CASE
 WHEN management->>'mapping_status' IN ('Rejected','Not applicable') THEN '[]'::jsonb
 WHEN management->>'mapping_status'='Accepted' OR jsonb_array_length(coalesce(management->'service_principal_ids','[]'))>0 THEN coalesce(management->'service_principal_ids','[]')
 ELSE coalesce(source->'service_principal_ids','[]') END) id WHERE coalesce(source->>'tenant','')<>''
$fn$;
CREATE FUNCTION public.maintain_asset_application_links() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE p text:=left(TG_TABLE_NAME,length(TG_TABLE_NAME)-length('assets')); BEGIN
 IF TG_OP<>'INSERT' THEN
  EXECUTE format('DELETE FROM %I.%I WHERE asset_id=$1',TG_TABLE_SCHEMA,p||'asset_application_links') USING OLD.id;
 END IF;
 IF TG_OP<>'DELETE' THEN
  EXECUTE format('INSERT INTO %I.%I SELECT $1,e.* FROM public.asset_application_edges($2,$3) e',TG_TABLE_SCHEMA,p||'asset_application_links') USING NEW.id,NEW.source,NEW.management;
 END IF;
 RETURN NULL;
END $fn$;
