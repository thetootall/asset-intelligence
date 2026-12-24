\set ON_ERROR_STOP on
\getenv runtime_password SAM_RUNTIME_PASSWORD
-- An unmarked existing database is never adopted.
DO $gate$
BEGIN
  IF to_regclass('public.collector_deployment_edition') IS NULL THEN
    IF to_regclass('public._sqlx_migrations') IS NOT NULL
       OR to_regclass('public.source_documents') IS NOT NULL THEN
      RAISE EXCEPTION 'Existing unmarked application database: recipient bootstrap refused';
    END IF;
  ELSE
    IF NOT EXISTS (SELECT 1 FROM public.collector_deployment_edition WHERE id AND edition='recipient-v1') THEN
      RAISE EXCEPTION 'Deployment edition mismatch';
    END IF;
  END IF;
END $gate$;
SELECT format('CREATE ROLE software_asset_manager_app LOGIN PASSWORD %L', :'runtime_password')
WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname='software_asset_manager_app') \gexec
GRANT CONNECT ON DATABASE software_asset_manager TO software_asset_manager_app;
CREATE SCHEMA IF NOT EXISTS collection AUTHORIZATION software_asset_manager_app;
GRANT USAGE,CREATE ON SCHEMA public,collection TO software_asset_manager_app;
CREATE TABLE IF NOT EXISTS public.collector_deployment_edition (
 id boolean PRIMARY KEY DEFAULT true CHECK(id), edition text NOT NULL
);
INSERT INTO public.collector_deployment_edition(id,edition) VALUES(true,'recipient-v1')
ON CONFLICT(id) DO NOTHING;
REVOKE ALL ON public.collector_deployment_edition FROM PUBLIC;
GRANT SELECT ON public.collector_deployment_edition TO software_asset_manager_app;

