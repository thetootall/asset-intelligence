CREATE TABLE jamf_configuration (id boolean PRIMARY KEY DEFAULT true CHECK(id), config jsonb NOT NULL, version bigint NOT NULL DEFAULT 1, last_check jsonb, updated_by text NOT NULL);
CREATE TABLE jamf_run_state (run_id uuid PRIMARY KEY REFERENCES collection.runs(id), fingerprint text NOT NULL);
CREATE TABLE jamf_receipts (run_id uuid NOT NULL REFERENCES collection.runs(id), object_id text NOT NULL, digest text NOT NULL, committed_at timestamptz NOT NULL DEFAULT clock_timestamp(), PRIMARY KEY(run_id,object_id));
CREATE INDEX jamf_profile_grid_idx ON source_device_profiles(lower(data->>'DeviceName'),object_id) WHERE source_id='jamf_devices' AND collection='Resources' AND retired_at IS NULL;
DROP TRIGGER source_device_profile ON source_records;
CREATE TRIGGER source_device_profile AFTER INSERT OR UPDATE ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('entra_devices','intune_devices','defender_devices','jamf_devices') AND NEW.collection='Resources') EXECUTE FUNCTION public.maintain_device_profile();
CREATE TRIGGER jamf_entity_profile AFTER INSERT OR UPDATE ON source_records FOR EACH ROW WHEN (NEW.source_id='jamf_devices' AND NEW.collection IN ('Software','SoftwareReleases','SoftwareInstallations','SoftwareEvidence')) EXECUTE FUNCTION public.maintain_entity_profile();
CREATE INDEX jamf_required_app_idx ON source_entity_profiles((data->>'inventory_id'),(data->>'bundle_id')) WHERE source_id='jamf_devices' AND collection='SoftwareInstallations' AND retired_at IS NULL;
