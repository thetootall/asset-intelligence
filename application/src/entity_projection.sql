LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_entity_profiles (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL, collection text NOT NULL, tenant_id text NOT NULL,
 object_id text NOT NULL, parent_id text NOT NULL, ordinal bigint NOT NULL,
 data jsonb NOT NULL, retired_at timestamptz,
 name_key text GENERATED ALWAYS AS (lower(regexp_replace(btrim(coalesce(data->>'DisplayName',data->>'OfficialApplicationName','')),'[[:space:]]+',' ','g'))) STORED,
 upn_key text GENERATED ALWAYS AS (lower(btrim(coalesce(data->>'UserPrincipalName','')))) STORED,
 mail_key text GENERATED ALWAYS AS (lower(btrim(coalesce(data->>'Mail','')))) STORED
);
CREATE INDEX source_entity_object_idx ON source_entity_profiles(source_id,collection,tenant_id,object_id) WHERE retired_at IS NULL;
CREATE INDEX source_entity_parent_idx ON source_entity_profiles(source_id,collection,tenant_id,parent_id,ordinal) WHERE retired_at IS NULL;
CREATE INDEX source_entity_page_idx ON source_entity_profiles(source_id,collection,tenant_id,name_key,object_id) WHERE retired_at IS NULL;
CREATE INDEX source_entity_upn_idx ON source_entity_profiles(source_id,collection,tenant_id,upn_key) WHERE retired_at IS NULL;
CREATE INDEX source_entity_mail_idx ON source_entity_profiles(source_id,collection,tenant_id,mail_key) WHERE retired_at IS NULL;
CREATE INDEX source_entity_app_idx ON source_entity_profiles(source_id,collection,tenant_id,lower(data->>'AppId')) WHERE retired_at IS NULL;
CREATE INDEX source_entity_svr_idx ON source_entity_profiles(source_id,collection,tenant_id,(data->>'SvrRequestKey')) WHERE retired_at IS NULL;
CREATE INDEX source_entity_unit_idx ON source_entity_profiles(source_id,collection,tenant_id,lower(data->>'WorkdayBusinessLineCode')) WHERE retired_at IS NULL;
CREATE INDEX source_entity_unit_name_idx ON source_entity_profiles(source_id,collection,tenant_id,lower(data->>'WorkdayBusinessLineCodeName')) WHERE retired_at IS NULL;
CREATE INDEX source_entity_package_resources_idx ON source_entity_profiles USING gin(public.package_resource_ids(data)) WHERE retired_at IS NULL AND source_id='packages' AND collection='Packages';
CREATE INDEX source_entity_assignment_group_idx ON source_entity_profiles(tenant_id,lower(data->>'GroupObjectId')) WHERE retired_at IS NULL AND source_id='assignments' AND collection='Records';
CREATE INDEX source_entity_assignment_person_idx ON source_entity_profiles(tenant_id,lower(data->>'PrincipalId')) WHERE retired_at IS NULL AND source_id='assignments' AND collection='Records';
CREATE INDEX source_entity_m365_person_idx ON source_entity_profiles(tenant_id,lower(data->>'DirectoryUserId')) WHERE retired_at IS NULL AND source_id='m365' AND collection='UserMetrics';
CREATE INDEX source_entity_m365_upn_idx ON source_entity_profiles(tenant_id,lower(data->>'UserPrincipalName')) WHERE retired_at IS NULL AND source_id='m365' AND collection='UserMetrics';
CREATE VIEW source_entity_current AS SELECT row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,data,name_key,upn_key,mail_key
 FROM source_entity_profiles WHERE retired_at IS NULL;
INSERT INTO source_entity_profiles(row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,data,retired_at)
 SELECT row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,public.entity_profile(source_id,collection,data),retired_at
 FROM source_records WHERE source_id IN ('users','enterprise','groups','governance','provisioning','packages','assignments','access','m365','svr','sdhc_guests','entra_soa','exchange_soa','onprem_ad','intune_devices','defender_devices','shadow_ai','defender_cloud_apps','defender_endpoint')
 AND collection IN ('Users','Resources','Members','Packages','Records','DailyActivity','UserMetrics','Subscriptions','FailedApplicationQuerySamples','CloudEvidence','SoftwareReleases','SoftwareInstallations','SoftwareEvidence')
 AND public.entity_profile(source_id,collection,data) IS NOT NULL;
CREATE TRIGGER source_entity_insert AFTER INSERT ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('users','enterprise','groups','governance','provisioning','packages','assignments','access','m365','svr','sdhc_guests','entra_soa','exchange_soa','onprem_ad','intune_devices','defender_devices','shadow_ai','defender_cloud_apps','defender_endpoint') AND NEW.collection IN ('Users','Resources','Members','Packages','Records','DailyActivity','UserMetrics','Subscriptions','FailedApplicationQuerySamples','CloudEvidence','SoftwareReleases','SoftwareInstallations','SoftwareEvidence'))
 EXECUTE FUNCTION public.maintain_entity_profile();
CREATE TRIGGER source_entity_update AFTER UPDATE ON source_records FOR EACH ROW
 WHEN ((NEW.source_id IN ('users','enterprise','groups','governance','provisioning','packages','assignments','access','m365','svr','sdhc_guests','entra_soa','exchange_soa','onprem_ad','intune_devices','defender_devices','shadow_ai','defender_cloud_apps','defender_endpoint') AND NEW.collection IN ('Users','Resources','Members','Packages','Records','DailyActivity','UserMetrics','Subscriptions','FailedApplicationQuerySamples','CloudEvidence','SoftwareReleases','SoftwareInstallations','SoftwareEvidence'))
 OR (OLD.source_id IN ('users','enterprise','groups','governance','provisioning','packages','assignments','access','m365','svr','sdhc_guests','entra_soa','exchange_soa','onprem_ad','intune_devices','defender_devices','shadow_ai','defender_cloud_apps','defender_endpoint') AND OLD.collection IN ('Users','Resources','Members','Packages','Records','DailyActivity','UserMetrics','Subscriptions','FailedApplicationQuerySamples','CloudEvidence','SoftwareReleases','SoftwareInstallations','SoftwareEvidence')))
 EXECUTE FUNCTION public.maintain_entity_profile();
ANALYZE source_entity_profiles;
CREATE TABLE source_authority_records (
 row_id bigint NOT NULL REFERENCES source_records(row_id) ON DELETE CASCADE,
 source_id text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,kind text NOT NULL,data jsonb NOT NULL,
 PRIMARY KEY(row_id,object_id)
);
CREATE INDEX source_authority_identity_idx ON source_authority_records(tenant_id,object_id,source_id);
INSERT INTO source_authority_records
 SELECT r.row_id,r.source_id,r.tenant_id,a->>'Id',a->>'Kind',a FROM source_records r CROSS JOIN LATERAL jsonb_array_elements(coalesce(r.data->'Records','[]')) a
 WHERE r.source_id IN ('entra_soa','exchange_soa') AND r.collection='Resources';
CREATE TRIGGER source_authority_profile AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('entra_soa','exchange_soa') AND NEW.collection='Resources')
 EXECUTE FUNCTION public.maintain_authority_profile();
ANALYZE source_authority_records;
