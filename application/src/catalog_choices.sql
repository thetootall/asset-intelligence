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
