CREATE TABLE portfolio_asset_index(asset_id text PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,tenant_id text NOT NULL,name text NOT NULL,slug text NOT NULL,fields jsonb NOT NULL);
CREATE INDEX portfolio_asset_name_idx ON portfolio_asset_index(lower(name),asset_id);
CREATE INDEX portfolio_asset_slug_idx ON portfolio_asset_index(slug,asset_id);
CREATE TABLE portfolio_owner_refs(asset_id text NOT NULL REFERENCES portfolio_asset_index(asset_id) ON DELETE CASCADE,role text NOT NULL,kind text NOT NULL,value text NOT NULL,identity boolean NOT NULL,PRIMARY KEY(asset_id,role,kind,value,identity));
CREATE INDEX portfolio_owner_identity_idx ON portfolio_owner_refs(value,kind,identity,asset_id);
CREATE TRIGGER portfolio_index_maintained AFTER INSERT OR UPDATE OF source,management ON assets FOR EACH ROW EXECUTE FUNCTION public.maintain_portfolio_index();
INSERT INTO portfolio_asset_index SELECT id,coalesce(source->>'tenant',''),public.portfolio_effective(source,management,'name'),public.catalog_normalized_name(public.portfolio_effective(source,management,'name')),public.portfolio_fields(source,management) FROM assets;
INSERT INTO portfolio_owner_refs SELECT a.id,r.* FROM assets a CROSS JOIN LATERAL public.portfolio_owner_entries(a.source,a.management) r;
