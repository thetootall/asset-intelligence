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
