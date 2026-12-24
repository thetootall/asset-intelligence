CREATE INDEX source_m365_snapshot_idx ON source_records(tenant_id,(data->>'Report'),ordinal DESC)
 WHERE source_id='m365' AND collection='Snapshots' AND retired_at IS NULL;

CREATE INDEX source_m365_payload_ref_idx ON source_records(tenant_id,(data->>'PayloadId'))
 WHERE source_id='m365' AND collection='Snapshots';
