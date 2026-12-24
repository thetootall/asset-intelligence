, access_gaps AS MATERIALIZED (
 SELECT m.id,jsonb_agg(jsonb_build_object('name',a.data->>'DisplayName','source_service_principal_id',x.app_id,'app_id',a.data->>'AppId','basis',x.basis)) AS apps
 FROM mappings m JOIN user_apps x ON x.workspace='VALU8' AND x.user_id=lower(m.id)
 LEFT JOIN applications a ON a.workspace='VALU8' AND a.id=x.app_id
 LEFT JOIN assigned_clients dx ON dx.user_id=lower(m.destination_id) AND dx.client_id=a.data->>'AppId'
 WHERE dx.user_id IS NULL GROUP BY m.id
), m365_candidates AS MATERIALIZED (
 SELECT e.workspace,lower(e.data->>'DirectoryUserId') AS id,e.data FROM evidence e
 WHERE e.source_id='m365' AND e.collection='UserMetrics' AND nullif(e.data->>'DirectoryUserId','') IS NOT NULL
 UNION ALL
 SELECT u.workspace,lower(u.id),e.data FROM report_people u JOIN evidence e
 ON e.workspace=u.workspace AND nullif(lower(e.data->>'UserPrincipalName'),'')=lower(u.data->>'UserPrincipalName')
 WHERE e.source_id='m365' AND e.collection='UserMetrics' AND nullif(e.data->>'DirectoryUserId','') IS NULL
), m365_matches AS MATERIALIZED (
 SELECT workspace,id,CASE WHEN count(*)=1 THEN jsonb_agg(data)->0 END AS summary FROM m365_candidates GROUP BY workspace,id
), assessments AS (
 SELECT m.*,d.data AS destination,d.collected_at AS destination_collected_at,
 count(*) OVER(PARTITION BY m.destination_id) AS destination_matches,
 coalesce(missing.apps,'[]'::jsonb) AS access_gaps
 FROM mappings m LEFT JOIN people d ON d.workspace='DSUS' AND d.id=m.destination_id
 LEFT JOIN access_gaps missing ON missing.id=m.id
)
SELECT jsonb_build_object(
 'name',m.data->>'DisplayName','source_upn',m.data->>'UserPrincipalName','destination_name',m.destination->>'DisplayName','destination_upn',m.destination->>'UserPrincipalName',
 'match_status',CASE WHEN m.match_status='Connected' AND m.destination IS NULL THEN 'Stale mapping' ELSE m.match_status END,'match_method',m.method,
 'readiness',CASE WHEN m.disposition='NotMigrating' THEN 'Not migrating' WHEN m.destination IS NULL THEN 'Resolve identity'
 WHEN m.destination_matches>1 THEN 'Resolve shared destination' WHEN m.data->>'AccountEnabled' IS DISTINCT FROM 'true' OR m.destination->>'AccountEnabled' IS DISTINCT FROM 'true' THEN 'Review account state'
 WHEN m.method='AutomaticDisplayName' THEN 'Validate name-only match' WHEN jsonb_array_length(m.access_gaps)>0 THEN 'Validate application access' ELSE 'Mapped — validate cutover' END,
 'disposition',m.disposition,'migration_progress',m.progress,'decision_reason',m.reason,
 'source_enabled',m.data->'AccountEnabled','destination_enabled',m.destination->'AccountEnabled',
 'source_app_count',CASE WHEN sh.has_assignments AND sh.has_groups AND sh.has_enterprise THEN coalesce(sa.app_count,0) ELSE sa.app_count END,
 'destination_app_count',CASE WHEN m.destination IS NOT NULL AND dh.has_assignments AND dh.has_groups AND dh.has_enterprise THEN coalesce(da.app_count,0) ELSE da.app_count END,
 'application_access_gaps',m.access_gaps,'application_gap_count',jsonb_array_length(m.access_gaps),
 'source_apps',sa.apps,'destination_apps',da.apps,'source_licenses',m.data->'AssignedLicenses','destination_licenses',m.destination->'AssignedLicenses',
 'source_m365',sm.summary,'destination_m365',dm.summary,
 'readiness_notes',concat_ws('; ',CASE WHEN m.destination_id IS NOT NULL AND m.destination_matches>1 THEN 'Multiple VALU8 users map to this DSUS identity' END,
 CASE WHEN NOT coalesce(sh.has_assignments AND sh.has_groups AND sh.has_enterprise,false) THEN 'VALU8 access evidence incomplete' END,
 CASE WHEN NOT coalesce(dh.has_assignments AND dh.has_groups AND dh.has_enterprise,false) THEN 'DSUS access evidence incomplete' END,
 'App gaps use exact client ID and observed/direct-group assignments; different registrations and app roles require review',
 'M365 licensing, mailbox, OneDrive, Teams and application cutover require validation; mapping does not migrate data'),
 'source_collected_at',m.collected_at,'destination_collected_at',m.destination_collected_at,'source_evidence_dates',sh.collected,'destination_evidence_dates',dh.collected,
 'user_id',m.id,'source_workspace','VALU8','destination_user_id',m.destination_id,'destination_workspace','DSUS') AS data,m.id AS stable_key
FROM assessments m LEFT JOIN source_health sh ON sh.workspace='VALU8' LEFT JOIN source_health dh ON dh.workspace='DSUS'
LEFT JOIN app_summary sa ON sa.workspace='VALU8' AND sa.user_id=lower(m.id)
LEFT JOIN app_summary da ON da.workspace='DSUS' AND da.user_id=lower(m.destination_id)

LEFT JOIN m365_matches sm ON sm.workspace='VALU8' AND sm.id=lower(m.id)
LEFT JOIN m365_matches dm ON dm.workspace='DSUS' AND dm.id=lower(m.destination_id)
