WITH RECURSIVE related(id) AS (
 SELECT unnest(svr_refs) FROM approval_search WHERE kind='svr' AND id=$1
 UNION SELECT unnest(s.svr_refs) FROM approval_search s JOIN related r ON s.id=r.id WHERE s.kind='svr'
), ids AS (SELECT id FROM related UNION SELECT s.id FROM approval_search s,approval_search t
 WHERE t.kind='svr' AND t.id=$1 AND s.kind='svr' AND s.offboarding AND s.official_names && t.official_names)
SELECT jsonb_build_object('SvrRequestKey',s.id,'Description',s.svr_refs,'OfficialApplicationName',coalesce((SELECT n FROM unnest(s.official_names) n WHERE n=ANY(ARRAY(SELECT unnest(official_names) FROM approval_search WHERE kind='svr' AND id=$1)) LIMIT 1),s.official_names[1]),
 'AssessmentType',CASE WHEN s.offboarding THEN 'Offboarding' ELSE '' END)
FROM ids JOIN approval_search s ON s.id=ids.id AND s.kind='svr' WHERE s.id<>$1 ORDER BY s.id
