, gap_counts AS (
 SELECT m.id,count(*) AS gaps FROM mappings m JOIN user_apps x ON x.workspace='VALU8' AND x.user_id=lower(m.id)
 LEFT JOIN applications a ON a.workspace='VALU8' AND a.id=x.app_id
 LEFT JOIN assigned_clients dx ON dx.user_id=lower(m.destination_id) AND dx.client_id=a.data->>'AppId'
 WHERE dx.user_id IS NULL GROUP BY m.id
), summary_assessments AS (
 SELECT m.*,d.data AS destination,count(*) OVER(PARTITION BY m.destination_id) AS destination_matches,coalesce(g.gaps,0) AS gaps
 FROM mappings m LEFT JOIN people d ON d.workspace='DSUS' AND d.id=m.destination_id LEFT JOIN gap_counts g ON g.id=m.id
), summary_rows AS MATERIALIZED (
 SELECT CASE WHEN match_status='Connected' AND destination IS NULL THEN 'Stale mapping' ELSE match_status END AS match_status,disposition,gaps,
 CASE WHEN disposition='NotMigrating' THEN 'Not migrating' WHEN destination IS NULL THEN 'Resolve identity'
 WHEN destination_matches>1 THEN 'Resolve shared destination' WHEN data->>'AccountEnabled' IS DISTINCT FROM 'true' OR destination->>'AccountEnabled' IS DISTINCT FROM 'true' THEN 'Review account state'
 WHEN method='AutomaticDisplayName' THEN 'Validate name-only match' WHEN gaps>0 THEN 'Validate application access' ELSE 'Mapped — validate cutover' END AS readiness
 FROM summary_assessments
), summary_breakdowns AS (
 SELECT field,jsonb_agg(jsonb_build_object('label',label,'count',n) ORDER BY label) AS data FROM (
  SELECT 'readiness' field,coalesce(readiness,'Unknown') label,count(*) n FROM summary_rows GROUP BY readiness
  UNION ALL SELECT 'match_status',coalesce(match_status,'Unknown'),count(*) FROM summary_rows GROUP BY match_status
  UNION ALL SELECT 'disposition',coalesce(disposition,'Unknown'),count(*) FROM summary_rows GROUP BY disposition
 ) counts GROUP BY field
)
SELECT jsonb_build_object('metrics',jsonb_build_object('users',count(*),'connected',count(*) FILTER(WHERE match_status='Connected'),
 'unmatched',count(*) FILTER(WHERE readiness='Resolve identity'),'ambiguous',count(*) FILTER(WHERE match_status='Ambiguous'),
 'not_migrating',count(*) FILTER(WHERE disposition='NotMigrating'),'users_with_app_gaps',count(*) FILTER(WHERE gaps>0)),
 'breakdowns',jsonb_build_object('readiness','[]'::jsonb,'match_status','[]'::jsonb,'disposition','[]'::jsonb)||coalesce((SELECT jsonb_object_agg(field,data) FROM summary_breakdowns),'{}'),
 'source_evidence_dates',(SELECT collected FROM source_health WHERE workspace='VALU8'),
 'destination_evidence_dates',(SELECT collected FROM source_health WHERE workspace='DSUS')) AS data
FROM summary_rows
