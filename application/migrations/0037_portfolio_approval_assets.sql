-- Preserve every existing reviewed link while allowing one SVR to cover several assets.
ALTER TABLE platform_portfolio_approvals
    ADD COLUMN asset_ids JSONB NOT NULL DEFAULT '[]'::jsonb
    CHECK (jsonb_typeof(asset_ids) = 'array');

UPDATE platform_portfolio_approvals
SET asset_ids = jsonb_build_array(asset_id)
WHERE asset_id IS NOT NULL;

-- asset_id remains the first selected asset for legacy readers. New writes save
-- both projections atomically; readers and inverse lookups use the complete list.
