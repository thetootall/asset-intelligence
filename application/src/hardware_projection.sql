LOCK TABLE source_records IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE source_legacy_software (
 row_id bigint REFERENCES source_records(row_id) ON DELETE CASCADE,slot bigint,data jsonb NOT NULL,PRIMARY KEY(row_id,slot)
);
CREATE TABLE source_device_people (
 row_id bigint REFERENCES source_records(row_id) ON DELETE CASCADE,tenant_id text NOT NULL,device_id text NOT NULL,user_id text NOT NULL,role text NOT NULL,
 PRIMARY KEY(row_id,user_id,role)
);
CREATE INDEX source_device_people_user_idx ON source_device_people(tenant_id,user_id,device_id);
INSERT INTO source_legacy_software SELECT r.row_id,s.slot,s.data FROM source_records r CROSS JOIN LATERAL public.legacy_software_rows(r.source_id,r.object_id,r.data) s
 WHERE r.source_id IN ('intune_devices','defender_devices') AND r.collection='Resources';
INSERT INTO source_device_people SELECT r.row_id,r.tenant_id,r.object_id,p.user_id,p.role FROM source_records r CROSS JOIN LATERAL public.device_people(r.data) p
 WHERE r.source_id='entra_devices' AND r.collection='Resources';
CREATE TRIGGER source_device_links_insert AFTER INSERT ON source_records FOR EACH ROW
 WHEN (NEW.source_id IN ('entra_devices','intune_devices','defender_devices') AND NEW.collection='Resources') EXECUTE FUNCTION public.maintain_device_links();
CREATE TRIGGER source_device_links_update AFTER UPDATE ON source_records FOR EACH ROW
 WHEN ((NEW.source_id IN ('entra_devices','intune_devices','defender_devices') AND NEW.collection='Resources') OR (OLD.source_id IN ('entra_devices','intune_devices','defender_devices') AND OLD.collection='Resources')) EXECUTE FUNCTION public.maintain_device_links();
-- References and dates only: never duplicate the multi-million-row binary payload.
CREATE TABLE source_hardware_contributions (
 row_id bigint PRIMARY KEY REFERENCES source_records(row_id) ON DELETE CASCADE,
 summary_id uuid NOT NULL,first_seen timestamptz,last_seen timestamptz,active boolean NOT NULL,event_count bigint
);
CREATE INDEX source_hardware_group_idx ON source_hardware_contributions(summary_id) WHERE active;
CREATE TABLE source_hardware_summaries (
 id uuid PRIMARY KEY,source_id text NOT NULL,collection text NOT NULL,tenant_id text NOT NULL,
 inventory_id text NOT NULL,data jsonb NOT NULL,observations bigint NOT NULL,sample_row_id bigint NOT NULL
);
CREATE INDEX source_hardware_device_idx ON source_hardware_summaries(source_id,collection,tenant_id,inventory_id);
INSERT INTO source_hardware_contributions
 SELECT row_id,public.hardware_key(tenant_id,source_id,object_id,data),nullif(data->>'FirstSeen','')::timestamptz,nullif(data->>'LastSeen','')::timestamptz,retired_at IS NULL,nullif(data->>'ObservationCount','')::bigint
 FROM source_records WHERE (source_id='defender_peripherals' AND collection='Peripherals') OR (source_id='defender_software_evidence' AND collection='BinaryEvidence');
INSERT INTO source_hardware_summaries
 SELECT g.summary_id,r.source_id,r.collection,r.tenant_id,coalesce(r.data->>'DeviceId',r.parent_id),
 public.hardware_identity(r.source_id,r.object_id,r.data)||jsonb_build_object('FirstSeen',g.first_seen,'LastSeen',g.last_seen)||CASE WHEN r.source_id='defender_peripherals' THEN jsonb_build_object('ObservationCount',g.event_count) ELSE '{}'::jsonb END,g.observations,g.row_id
 FROM (SELECT summary_id,min(row_id) row_id,min(first_seen) first_seen,max(last_seen) last_seen,count(*) observations,CASE WHEN count(*)=count(event_count) THEN sum(event_count)::bigint END event_count
 FROM source_hardware_contributions WHERE active GROUP BY summary_id) g JOIN source_records r ON r.row_id=g.row_id;
CREATE TRIGGER source_hardware_group AFTER INSERT OR UPDATE OR DELETE ON source_hardware_contributions FOR EACH ROW EXECUTE FUNCTION public.maintain_hardware_group();
CREATE TRIGGER source_hardware_insert AFTER INSERT ON source_records FOR EACH ROW
 WHEN ((NEW.source_id='defender_peripherals' AND NEW.collection='Peripherals') OR (NEW.source_id='defender_software_evidence' AND NEW.collection='BinaryEvidence')) EXECUTE FUNCTION public.maintain_hardware_record();
CREATE TRIGGER source_hardware_update AFTER UPDATE ON source_records FOR EACH ROW
 WHEN ((NEW.source_id='defender_peripherals' AND NEW.collection='Peripherals') OR (NEW.source_id='defender_software_evidence' AND NEW.collection='BinaryEvidence')
 OR (OLD.source_id='defender_peripherals' AND OLD.collection='Peripherals') OR (OLD.source_id='defender_software_evidence' AND OLD.collection='BinaryEvidence')) EXECUTE FUNCTION public.maintain_hardware_record();
ANALYZE source_hardware_contributions;
ANALYZE source_hardware_summaries;

CREATE INDEX source_device_link_idx ON source_device_profiles(source_id,collection,tenant_id,lower(CASE source_id WHEN 'intune_devices' THEN data->>'AzureADDeviceId' ELSE data->>'AadDeviceId' END)) WHERE retired_at IS NULL;
ANALYZE source_device_people;
ANALYZE source_legacy_software;
