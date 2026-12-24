, candidates AS (
 SELECT s.id AS source_id,d.id AS destination_id,1 AS priority,'AutomaticExactUpn'::text AS method FROM people s JOIN people d ON d.workspace='DSUS'
 AND nullif(s.upn_key,'')=d.upn_key WHERE s.workspace='VALU8'
 UNION ALL
 SELECT s.id,d.id,2,'AutomaticMail' FROM people s JOIN people d ON d.workspace='DSUS'
 AND nullif(s.mail_key,'')=d.mail_key WHERE s.workspace='VALU8'
 UNION ALL
 SELECT s.id,d.id,3,'AutomaticDisplayName' FROM people s JOIN people d ON d.workspace='DSUS'
 AND nullif(s.name_key,'')=d.name_key WHERE s.workspace='VALU8'
), unique_candidates AS (
 SELECT source_id,priority,min(destination_id) AS destination_id,min(method) AS method FROM candidates GROUP BY source_id,priority HAVING count(DISTINCT destination_id)=1
), automatic AS (
 SELECT DISTINCT ON(source_id) * FROM unique_candidates ORDER BY source_id,priority
), mappings AS (
 SELECT s.*,CASE WHEN saved.source_user_id IS NOT NULL THEN saved.destination_user_id::text ELSE a.destination_id END AS destination_id,
 CASE WHEN saved.source_user_id IS NOT NULL THEN saved.method ELSE a.method END AS method,
 CASE WHEN saved.source_user_id IS NOT NULL THEN saved.status WHEN a.destination_id IS NOT NULL THEN 'Connected'
 WHEN EXISTS(SELECT 1 FROM candidates c WHERE c.source_id=s.id) THEN 'Ambiguous' ELSE 'Unmatched' END AS match_status,
 coalesce(dec.disposition,'Review') AS disposition,coalesce(dec.progress,'NotStarted') AS progress,dec.reason
 FROM people s LEFT JOIN automatic a ON a.source_id=s.id
 LEFT JOIN tenant_integration_user_mappings saved ON saved.tenant_code='VALU8' AND saved.source_user_id::text=s.id
 LEFT JOIN tenant_integration_dispositions dec ON dec.tenant_code='VALU8' AND dec.entity_type='user' AND dec.object_id::text=s.id
 WHERE s.workspace='VALU8'
), assigned_clients AS MATERIALIZED (
 SELECT DISTINCT dx.user_id,da.data->>'AppId' AS client_id FROM user_apps dx JOIN applications da
 ON da.workspace='DSUS' AND da.id=dx.app_id WHERE dx.workspace='DSUS' AND dx.assigned
)
