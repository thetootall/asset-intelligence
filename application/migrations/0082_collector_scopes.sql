-- Configuration only. Accepted evidence and checkpoints are untouched.
CREATE TABLE collector_scope_settings (
    source_id text PRIMARY KEY,
    version bigint NOT NULL CHECK (version > 0),
    scope jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    updated_by text NOT NULL
);
ALTER TABLE collection.runs ADD COLUMN collector_scopes jsonb NOT NULL DEFAULT '{}';
ALTER TABLE collection.runs ADD COLUMN configuration jsonb NOT NULL DEFAULT '{}';
ALTER TABLE source_ingestion_runs ADD COLUMN configuration jsonb NOT NULL DEFAULT '{}';
UPDATE source_ingestion_runs SET configuration=jsonb_build_object('schema_version',1,'legacy',true,'source_id',source_id,'kind',kind);
-- Existing jobs retain their own selection/periods and plans. This is a format
-- transition, not adoption of the new editable defaults.
UPDATE collection.runs r SET configuration=jsonb_build_object(
 'schema_version',1,'legacy',true,'sources',r.sources,'requested_sources',r.requested_sources,
 'm365_periods',r.m365_periods,'profiles','{}'::jsonb);
DO $$ DECLARE t record; BEGIN
 FOR t IN SELECT lower(code)||'_' prefix FROM platform_tenants LOOP
  IF to_regclass(format('collection.%I',t.prefix||'runs')) IS NOT NULL THEN
   EXECUTE format('CREATE TABLE %I (source_id text PRIMARY KEY,version bigint NOT NULL CHECK(version>0),scope jsonb NOT NULL,updated_at timestamptz NOT NULL DEFAULT now(),updated_by text NOT NULL)',t.prefix||'collector_scope_settings');
   EXECUTE format('ALTER TABLE collection.%I ADD COLUMN collector_scopes jsonb NOT NULL DEFAULT ''{}''',t.prefix||'runs');
   EXECUTE format('ALTER TABLE collection.%I ADD COLUMN configuration jsonb NOT NULL DEFAULT ''{}''',t.prefix||'runs');
   EXECUTE format('UPDATE collection.%I r SET configuration=jsonb_build_object(''schema_version'',1,''legacy'',true,''sources'',r.sources,''requested_sources'',r.requested_sources,''m365_periods'',r.m365_periods,''profiles'',''{}''::jsonb)',t.prefix||'runs');
  END IF;
  IF to_regclass(format('public.%I',t.prefix||'source_ingestion_runs')) IS NOT NULL THEN
   EXECUTE format('ALTER TABLE %I ADD COLUMN configuration jsonb NOT NULL DEFAULT ''{}''',t.prefix||'source_ingestion_runs');
   EXECUTE format('UPDATE %I SET configuration=jsonb_build_object(''schema_version'',1,''legacy'',true,''source_id'',source_id,''kind'',kind)',t.prefix||'source_ingestion_runs');
  END IF;
 END LOOP;
END $$;
-- Preserve the configuration still available for legacy jobs. Jamf's existing
-- fingerprint check continues to reject a resume if an older profile is missing.
DO $$ DECLARE t record; BEGIN
 FOR t IN SELECT ''::text prefix,'DSUS'::text workspace UNION ALL SELECT lower(code)||'_',code FROM platform_tenants LOOP
  IF to_regclass(format('collection.%I',t.prefix||'runs')) IS NOT NULL THEN
   IF to_regclass(format('public.%I',t.prefix||'jamf_configuration')) IS NOT NULL THEN
    EXECUTE format('UPDATE collection.%I r SET collector_scopes=jsonb_build_object(''jamf_devices'',jsonb_build_object(''version'',0,''connector'',jsonb_build_object(''version'',j.version,''configuration'',j.config))) FROM %I j WHERE r.sources ? ''jamf_devices''',t.prefix||'runs',t.prefix||'jamf_configuration');
   END IF;
   EXECUTE format('UPDATE collection.%I r SET collector_scopes=r.collector_scopes || s.profiles FROM (SELECT run_id,jsonb_object_agg(source,jsonb_build_object(''version'',0,''selection'',selection)) profiles FROM platform_defender_run_scopes CROSS JOIN LATERAL unnest(ARRAY[''defender_cloud_apps'',''defender_endpoint'',''entra_devices'']) source WHERE workspace=%L GROUP BY run_id) s WHERE r.id=s.run_id',t.prefix||'runs',t.workspace);
   EXECUTE format('UPDATE collection.%I SET configuration=jsonb_set(configuration,''{profiles}'',collector_scopes)',t.prefix||'runs');
  END IF;
 END LOOP;
END $$;
UPDATE collection.runs r SET collector_scopes=r.collector_scopes || jsonb_build_object('svr',jsonb_build_object('version',j.config_version,'connector',jsonb_build_object('version',j.config_version,'configuration',j.configuration)),'sdhc_guests',jsonb_build_object('version',j.config_version,'connector',jsonb_build_object('version',j.config_version,'configuration',j.configuration))) FROM jira_run_configs j WHERE r.id=j.run_id;
UPDATE collection.runs SET configuration=jsonb_set(configuration,'{profiles}',collector_scopes);
