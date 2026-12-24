WITH target AS MATERIALIZED (SELECT * FROM approval_search WHERE kind='svr' AND id=$1),
matched AS (
 SELECT c.kind,c.id FROM approval_search c,target t WHERE c.kind IN ('asset','application') AND c.terms && t.terms
 UNION SELECT c.kind,c.id FROM approval_search c,target t WHERE c.kind='application' AND c.domains && t.domain_suffixes
 UNION SELECT c.kind,c.id FROM approval_search c,target t WHERE c.kind='application' AND c.domain_suffixes && t.domains
 UNION SELECT c.kind,c.id FROM approval_search c,target t WHERE c.kind IN ('asset','application') AND c.id<>'' AND strpos(t.narrative,c.id)>0
), ranked AS (SELECT kind,id,row_number() OVER(PARTITION BY kind ORDER BY id) ordinal,count(*) OVER(PARTITION BY kind) total FROM matched)
SELECT jsonb_build_object('kind',kind,'id',id,'total',total) FROM ranked WHERE ordinal<=200 ORDER BY kind,id
