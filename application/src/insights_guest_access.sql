-- Current enabled guests. Never infer a guest email from the #EXT# encoded UPN.
WITH people AS (
 SELECT DISTINCT ON (r.object_id) r.object_id,r.data,d.source_completed_at AS collected_at,
   nullif(lower(trim(r.data->>'Mail')),'') AS email
 FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id
 WHERE r.source_id='users' AND r.collection='Users' AND r.tenant_id=$1
   AND d.metadata->>'collection_status'='Complete'
   AND lower(r.data->>'UserType')='guest' AND r.data->'AccountEnabled'='true'::jsonb
 ORDER BY r.object_id,r.ordinal DESC
), email_counts AS (
 SELECT email,count(*) AS n FROM people WHERE email IS NOT NULL GROUP BY email
), requests AS (
 SELECT DISTINCT ON (r.object_id) r.object_id,r.data,d.source_completed_at AS collected_at
 FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id
 WHERE r.source_id='sdhc_guests' AND r.collection='Records' AND r.tenant_id=$1
   AND d.metadata->>'collection_status'='Complete'
   AND r.data->'InFilter'='true'::jsonb AND r.data->'FormSubmitted'='true'::jsonb
 ORDER BY r.object_id,r.ordinal DESC
)
SELECT jsonb_build_object(
 'name',p.data->'DisplayName','userprincipalname',p.data->'UserPrincipalName','email',p.data->'Mail',
 'account_created_at',p.data->'CreatedDateTime','account_enabled',p.data->'AccountEnabled','user_id',p.object_id,
 'ticket_key',r.data->'TicketKey','ticket_url',r.data->'JiraIssueUrl','ticket_status',r.data->'TicketStatus',
 'ticket_created_at',r.data->'TicketCreatedAt','ticket_updated_at',r.data->'TicketUpdatedAt',
 'sponsor',r.data->'Sponsor','submitted_by',r.data->'SubmittedBy'->'displayName',
 'reporter',r.data->'Reporter'->'displayName','requested_for',r.data->'RequestedFor'->'displayName',
 'access_action',r.data->'AccessAction','requested_access',r.data->'RequestedAccess',
 'requested_start_date',r.data->'RequestedStartDate','requested_end_date',r.data->'RequestedEndDate',
 'match_status',CASE WHEN p.email IS NULL THEN 'Guest email unavailable' WHEN e.n>1 THEN 'Ambiguous guest email'
   WHEN r.object_id IS NULL THEN 'No matching submitted request' ELSE 'Exact email' END,
 'quality_flags',r.data->'QualityFlags','directory_collected_at',p.collected_at,
 'requests_collected_at',(SELECT source_completed_at FROM source_documents WHERE id='sdhc_guests')
) AS data,p.object_id||':'||coalesce(r.object_id,'unmatched') AS stable_key
FROM people p LEFT JOIN email_counts e ON e.email=p.email
LEFT JOIN requests r ON e.n=1 AND lower(trim(r.data->>'GuestEmail'))=p.email
