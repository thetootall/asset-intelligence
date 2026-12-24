WITH heads AS MATERIALIZED (
 SELECT s.data,s.object_id FROM unnest(ARRAY['D7','D30','D90','D180']) p
 CROSS JOIN LATERAL (
   SELECT data,object_id FROM source_current_records s
   WHERE source_id='m365' AND collection='Snapshots' AND tenant_id=$1
    AND data->>'Report'=$2 AND data->>'ReportPeriod'=p AND data->>'Status'='Captured'
    AND EXISTS(SELECT 1 FROM collection.runs r WHERE r.id::text=s.data->>'RunId' AND r.status='Succeeded')
   ORDER BY ordinal DESC LIMIT 90
 ) s
), payloads AS MATERIALIZED (
 SELECT DISTINCT data->>'PayloadId' payload_id FROM heads
), summaries AS MATERIALIZED (
 SELECT payloads.payload_id, a.summary FROM payloads CROSS JOIN LATERAL (
   /*SUMMARY*/
 ) a(summary)
)
SELECT coalesce(jsonb_agg(jsonb_build_object('snapshot',h.data || jsonb_build_object('id',h.object_id),'summary',s.summary)
 ORDER BY h.data->>'CollectedAt'), '[]'::jsonb)
FROM heads h JOIN summaries s ON s.payload_id=h.data->>'PayloadId'
