-- Root control-plane settings. Never persist delegated SharePoint credentials.
ALTER TABLE platform_ingestion_setups ADD COLUMN input_config JSONB NOT NULL DEFAULT '{}';
