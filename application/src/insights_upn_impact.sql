, affected AS (
 SELECT u.*,split_part(trim(u.data->>'UserPrincipalName'),'@',1)||'@datasite.com' AS proposed_upn
 FROM people u WHERE lower(split_part(trim(u.data->>'UserPrincipalName'),'@',2)) IN ('blueflame.ai','grata.com')
), provisioning AS (
 SELECT object_id AS app_id,data FROM evidence WHERE source_id='provisioning' AND collection='Resources'
), upn_mappings AS (
 SELECT DISTINCT p.app_id,mapping FROM provisioning p CROSS JOIN LATERAL jsonb_array_elements(coalesce(p.data->'UpnMappings','[]')) mapping
), mapping_summary AS MATERIALIZED (
 SELECT app_id,jsonb_agg(mapping) AS mappings FROM upn_mappings GROUP BY app_id
), identity_addresses AS MATERIALIZED (
 SELECT id,data->>'UserPrincipalName' AS upn,lower(data->>'Mail') AS address FROM people WHERE nullif(data->>'Mail','') IS NOT NULL
 UNION
 SELECT u.id,u.data->>'UserPrincipalName',substring(lower(v) from 6) FROM people u
 CROSS JOIN LATERAL jsonb_array_elements_text(CASE WHEN jsonb_typeof(u.data->'ProxyAddresses')='array' THEN u.data->'ProxyAddresses' ELSE '[]'::jsonb END) v
 WHERE lower(v) LIKE 'smtp:%'
), destination_conflicts AS MATERIALIZED (
 SELECT u.id,jsonb_build_object('user_id',d.id,'upn',d.data->>'UserPrincipalName','basis','Existing destination UPN') AS conflict
 FROM affected u JOIN people d ON d.id<>u.id AND d.upn_key=lower(u.proposed_upn)
 UNION ALL
 SELECT u.id,jsonb_build_object('user_id',d.id,'upn',d.data->>'UserPrincipalName','proposed_upn',d.proposed_upn,'basis','Proposed destination UPN')
 FROM affected u JOIN affected d ON d.id<>u.id AND lower(d.proposed_upn)=lower(u.proposed_upn)
), upn_conflicts AS MATERIALIZED (
 SELECT id,jsonb_agg(conflict) AS conflicts FROM destination_conflicts GROUP BY id
), alias_conflicts AS MATERIALIZED (
 SELECT u.id,jsonb_agg(jsonb_build_object('user_id',d.id,'upn',d.upn)) AS conflicts
 FROM affected u JOIN identity_addresses d ON d.id<>u.id AND d.address=lower(u.proposed_upn) GROUP BY u.id
), identity_checks AS MATERIALIZED (
 SELECT u.id,c.conflicts,a.conflicts AS alias_conflicts FROM affected u
 LEFT JOIN upn_conflicts c ON c.id=u.id LEFT JOIN alias_conflicts a ON a.id=u.id
), dynamic_rules AS MATERIALIZED (
 SELECT lower(mem.object_id) AS user_id,jsonb_agg(jsonb_build_object('group_id',g.object_id,'name',g.data->>'DisplayName','rule',g.data->>'MembershipRule')) AS rules
 FROM evidence g JOIN (SELECT DISTINCT workspace,parent_id,object_id FROM evidence WHERE source_id='groups' AND collection='Members') mem
 ON mem.workspace=g.workspace AND mem.parent_id=g.object_id
 WHERE g.source_id='groups' AND g.collection='Resources' AND (g.data->>'MembershipRule' ~* 'userPrincipalName|blueflame[.]ai|grata[.]com')
 GROUP BY lower(mem.object_id)
), impacts AS (
 SELECT u.*,x.app_id,x.basis,x.observed_logins,x.last_login,a.data AS app,p.data AS provisioning,
 ms.mappings,ic.conflicts,ic.alias_conflicts,dr.rules
 FROM affected u LEFT JOIN user_apps x ON x.workspace='DSUS' AND x.user_id=lower(u.id)
 LEFT JOIN applications a ON a.workspace='DSUS' AND a.id=x.app_id LEFT JOIN provisioning p ON p.app_id=x.app_id
 LEFT JOIN mapping_summary ms ON ms.app_id=x.app_id LEFT JOIN identity_checks ic ON ic.id=u.id
 LEFT JOIN dynamic_rules dr ON dr.user_id=lower(u.id)
)
SELECT jsonb_build_object(
 'name',i.data->>'DisplayName','current_upn',i.data->>'UserPrincipalName','proposed_upn',i.proposed_upn,'application',i.app->>'DisplayName',
 'impact',CASE WHEN i.conflicts IS NOT NULL THEN 'Blocked — destination UPN conflict' WHEN i.mappings IS NOT NULL THEN 'UPN provisioning mapping — validate update'
 WHEN i.app_id IS NULL THEN 'Unknown — no app relationship observed' WHEN lower(coalesce(i.app->>'PreferredSingleSignOnMode',i.app->>'SsoType'))='saml' THEN 'SAML — validate NameID / claims'
 ELSE 'Validate application sign-in identifier' END,
 'relationship_basis',i.basis,'account_enabled',i.data->'AccountEnabled','user_type',i.data->>'UserType',
 'onpremises_sync_enabled',i.data->'OnPremisesSyncEnabled','mail',i.data->>'Mail','proxy_addresses',i.data->'ProxyAddresses',
 'sso_mode',coalesce(i.app->>'PreferredSingleSignOnMode',i.app->>'SsoType'),'publisher',i.app->>'PublisherName',
 'dynamic_group_rules',i.rules,
 'upn_mappings',i.mappings,'upn_conflicts',i.conflicts,'mail_or_alias_conflicts',i.alias_conflicts,
 'observed_successful_logins',i.observed_logins,'last_observed_login',i.last_login,
 'recommended_action',concat_ws('; ',CASE WHEN i.conflicts IS NOT NULL THEN 'Resolve conflicting destination UPN before changing identity' END,
 CASE WHEN i.alias_conflicts IS NOT NULL THEN 'Review destination mail/proxy identity overlap' END,
 CASE WHEN i.data->>'OnPremisesSyncEnabled'='true' THEN 'Verify current source of authority and sync path' END,
 CASE WHEN i.mappings IS NOT NULL THEN 'Validate SCIM matching key and rename support; test one user before rollout' END,
 'Validate app-side identifier/SSO claims and recovery with the application owner; retain object IDs and test sign-in',
 'UPN-only scenario: mail/proxy addresses are unchanged; M365 client and OneDrive effects need separate validation'),
 'evidence_notes',concat_ws('; ',CASE WHEN NOT coalesce(sh.has_assignments AND sh.has_groups AND sh.has_enterprise,false) THEN 'Assignment or app evidence incomplete' END,
 CASE WHEN NOT coalesce(sh.has_access,false) THEN 'Login evidence unavailable' END,
 CASE WHEN i.provisioning IS NULL THEN 'Provisioning schema unavailable for this app' END,
 'Observed logins cover selected UTC dates only; absent logins are unknown, not proof of no use',
 'Dynamic group rules are shown for current direct memberships only; future membership is not simulated',
 'SAML NameID/claims and app-side account matching are not collected; no application is declared safe'),
 'directory_collected_at',i.collected_at,'evidence_dates',sh.collected,'user_id',i.id,'service_principal_id',i.app_id) AS data,
 i.id||':'||coalesce(i.app_id,'') AS stable_key
FROM impacts i LEFT JOIN source_health sh ON sh.workspace='DSUS'
