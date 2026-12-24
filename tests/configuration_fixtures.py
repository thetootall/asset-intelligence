"""Run recipient scope/frozen-job fixtures against disposable local PostgreSQL only."""
import argparse,json,pathlib,time,uuid,re
from local_smoke import run,ROOT

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--target-volume',required=True)
    p.add_argument('--registry-volume',required=True)
    p.add_argument('--report',required=True)
    p.add_argument('--filters',nargs='+',default=['collector_scope::tests::','scheduler_admin_migration_edit_pause_and_frozen_occurrences','scheduler_validation_and_job_backfill','scheduler_policy_upgrade_and_operational_health','cancellation_releases_only_safe_claims_and_never_restarts','replicas_share_dispatcher_ownership_and_release_after_failure','endpoint_day_resumes_and_publishes_atomically','endpoint_window_resumes_after_an_interrupted_chunk','nightly_restart_dependencies_and_windows','legacy_endpoint_recovery_does_not_block_next_core_chain','actual_collector_delta_no_change_failure_resume_and_removal'])
    a=p.parse_args()
    for volume in [a.target_volume,a.registry_volume]: run('volume','inspect',volume)
    net='collector-config-test-'+uuid.uuid4().hex[:10]; db=net+'-db'; worker=net+'-rust'
    try:
        run('network','create','--internal','--label','com.datasite.sam.purpose=test',net)
        run('run','-d','--rm','--name',db,'--label','com.datasite.sam.purpose=test','--network',net,
            '--tmpfs','/var/lib/postgresql/data:rw,size=2g','-e','POSTGRES_PASSWORD=local-fixture',
            '-e','POSTGRES_DB=sam_mcp_test_configuration','postgres:16')
        for _ in range(40):
            if run('exec',db,'pg_isready','-U','postgres',check=False).returncode==0: break
            time.sleep(.5)
        else: raise RuntimeError('Fixture PostgreSQL failed readiness')
        # Upstream fixtures CREATE DATABASE from template1. Mark only this disposable
        # template, so each isolated fixture DB satisfies the real recipient gate.
        # Do not disable or modify the compiled application edition check.
        run('exec','-i',db,'psql','-X','-U','postgres','-d','template1','-v','ON_ERROR_STOP=1',
            input="CREATE TABLE collector_deployment_edition(id boolean PRIMARY KEY,edition text); INSERT INTO collector_deployment_edition VALUES(true,'recipient-v1');")
        command=['run','--rm','--name',worker,'--label','com.datasite.sam.purpose=test','--network',net,
            '--mount','type=bind,source='+str(ROOT/'application')+',target=/app,readonly',
            '--mount','type=volume,source='+a.target_volume+',target=/target',
            '--mount','type=volume,source='+a.registry_volume+',target=/usr/local/cargo/registry',
            '-w','/app','-e','CARGO_TARGET_DIR=/target','-e','SAM_RECIPIENT_BUILD=1',
            '-e','SAM_QUALITY_RUNTIME=/app/quality-runtime',
            '-e','SAM_INCREMENTAL_TEST_DATABASE_URL=postgresql://postgres:local-fixture@'+db+'/sam_mcp_test_configuration',
            '-e','DELTA_DIRECTORY=/tmp/recipient-fixtures',
            '-e','AZURE_TENANT_ID=22222222-2222-4222-8222-222222222222',
            'rust:1-bookworm','cargo','test','--locked','--offline']
        results={}; total=0
        for selected in a.filters:
            if not re.fullmatch(r'[A-Za-z0-9_:]+',selected): raise ValueError('Invalid test filter')
            result=run(*command,selected,'--','--ignored','--test-threads=1')
            match=re.search(r'test result: ok\. (\d+) passed; 0 failed',result.stdout)
            assert match and int(match[1])>0,result.stdout[-2000:]
            total+=int(match[1]);results[selected]={'passed':int(match[1]),'output':result.stdout}
            print('Passed '+selected,flush=True)
        pathlib.Path(a.report).write_text(json.dumps({'fixtureCount':total,'database':'disposable tmpfs; mocked providers only','results':results},indent=2))
        print(f'Passed {total} recipient database fixtures.')
    finally:
        for name in [worker,db]: run('rm','-f',name,check=False)
        run('network','rm',net,check=False)
        if run('ps','-a','--filter','name='+net,'--format','{{.Names}}').stdout.strip():
            raise RuntimeError('Owned fixture containers remain')

if __name__=='__main__': main()
