"""Opt-in local Docker integration tests. Creates only labelled, disposable local containers."""
import argparse,html,json,pathlib,subprocess,time,uuid
ROOT=pathlib.Path(__file__).resolve().parents[1]
def run(*args,check=True,input=None):
    p=subprocess.run(["docker",*args],input=input,text=True,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
    if check and p.returncode: raise RuntimeError("Local Docker check failed: "+" ".join(args[:3])+"\n"+p.stderr[-3000:]+"\n"+p.stdout[-1000:])
    return p
def main():
    parser=argparse.ArgumentParser(description=__doc__)
    source=parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--target-volume"); source.add_argument("--image")
    parser.add_argument("--report",required=True)
    parser.add_argument("--previous-image",help="Optional local recipient-v2 image: exercise 0082 to 0087 migration instead of a fresh schema")
    a=parser.parse_args()
    if a.previous_image and not a.image: parser.error('--previous-image requires --image')
    suffix=uuid.uuid4().hex[:10]; net="collector-test-"+suffix; db=net+"-db"; names=[]; result={}
    def psql(sql,db_name="software_asset_manager",check=True):
        return run("exec","-i","-e","PGPASSWORD=local-test-password",db,"psql","-X","-U","sam_bootstrap_admin","-d",db_name,"-v","ON_ERROR_STOP=1","-At",input=sql,check=check)
    def app_args(name,db_name="software_asset_manager"):
        args=["--name",name,"--label","com.datasite.sam.purpose=test","--network",net,
                "-e","DATABASE_URL=postgresql://software_asset_manager_app:local-runtime-password@"+db+":5432/"+db_name,
                "-e","NIGHTLY_COLLECTION_ENABLED=false","-e","APP_ENV=production","-e","AUTH_MODE=proxy","-e","SAM_ROOT_DISPLAY_NAME=Recipient Test",
                "-e","ADMIN_GROUP=collector.admin","-e","EDITOR_GROUP=collector.editor","-e","VIEWER_GROUP=collector.viewer"]
        if a.image: return args+["--read-only","--tmpfs","/tmp:rw,mode=1777",a.image]
        return args+["--mount","type=volume,source="+a.target_volume+",target=/target,readonly","rust:1-bookworm","/target/debug/software-asset-manager"]
    try:
        run("network","create","--internal","--label","com.datasite.sam.purpose=test",net)
        run("run","-d","--rm","--name",db,"--label","com.datasite.sam.purpose=test","--network",net,"--tmpfs","/var/lib/postgresql/data:rw,size=2g","-e","POSTGRES_PASSWORD=local-test-password","-e","POSTGRES_USER=sam_bootstrap_admin","-e","POSTGRES_DB=software_asset_manager","postgres:16")
        names.append(db)
        for _ in range(40):
            if run("exec",db,"pg_isready","-U","sam_bootstrap_admin",check=False).returncode==0: break
            time.sleep(.5)
        else: raise RuntimeError("PostgreSQL did not become ready")
        sql=(ROOT/"bootstrap/bootstrap.sql").read_text()
        for _ in range(2):
            run("exec","-i","-e","SAM_RUNTIME_PASSWORD=local-runtime-password","-e","PGPASSWORD=local-test-password",db,"psql","-X","-U","sam_bootstrap_admin","-d","software_asset_manager","-v","ON_ERROR_STOP=1",input=sql)
        result["bootstrapRerun"]="passed"
        if a.previous_image:
            current_image=a.image
            a.image=a.previous_image
            run('run','--rm',*app_args(net+'-previous'),'migrate')
            assert psql('SELECT max(version) FROM _sqlx_migrations;').stdout.strip()=='82'
            psql("INSERT INTO permission_policies(subject_type,subject,permissions,updated_by) VALUES('user','preserved@example.test','[\"collection.read\"]','v2-fixture');")
            a.image=current_image
        run("run","--rm",*app_args(net+"-migrate"),"migrate")
        if a.previous_image:
            assert psql("SELECT permissions::text FROM permission_policies WHERE subject='preserved@example.test';").stdout.strip()=='["collection.read"]'
            result['recipientV2ToV3MigrationAndPolicyPreservation']='passed'
        facts=psql("SELECT max(version) FROM _sqlx_migrations; SELECT count(*) FROM platform_portfolio_approval_seeds; SELECT count(*) FROM source_documents;").stdout.strip().splitlines()
        assert facts==["87","0","0"],facts
        result["migrationsThrough"]=87; result["originalSeedRows"]=0; result["acceptedSourceDocuments"]=0
        # Refuse a legacy/unmarked database before recipient migrations execute.
        psql("CREATE DATABASE legacy_test;")
        psql("CREATE TABLE _sqlx_migrations(version bigint);","legacy_test")
        denied=run("exec","-i","-e","SAM_RUNTIME_PASSWORD=local-runtime-password","-e","PGPASSWORD=local-test-password",db,"psql","-X","-U","sam_bootstrap_admin","-d","legacy_test","-v","ON_ERROR_STOP=1",input=sql,check=False)
        assert denied.returncode!=0 and "Existing unmarked" in denied.stderr
        denied=run("run","--rm",*app_args(net+"-legacy","legacy_test"),"migrate",check=False)
        assert denied.returncode!=0
        result["unmarkedDatabaseDenied"]="passed"
        for command,path,labels in [
          ("serve","/administrator",["Permission Manager","Request Activity","API Contracts","Tenant Workspaces","MCP Access","Database","Scheduler"]),
          ("serve-service","/service",["Collection","Changes","Sources","Dependency map","Setup & imports"])]:
            name=net+"-"+command; names.append(name)
            run("run","-d","--rm",*app_args(name),command)
            for _ in range(40):
                response=run("exec",name,"curl","-sf","http://localhost:8080/readyz",check=False)
                if response.returncode==0: break
                time.sleep(.5)
            else: raise RuntimeError(command+" failed readiness")
            page=run("exec",name,"curl","-sf","-H","X-Auth-Request-Email: operator@example.test","-H","X-Auth-Request-Groups: collector.admin","http://localhost:8080"+path).stdout
            for label in labels: assert label in html.unescape(page),(command,label)
            code=run("exec",name,"curl","-s","-o","/dev/null","-w","%{http_code}","http://localhost:8080"+path).stdout
            assert code in ("401","403"),(command,code)
            paths=['/api/permissions','/api/access/events','/api/contracts','/api/mcp/admin','/api/database','/api/scheduler','/api/insights/dashboard/groups'] if command=='serve' else ['/api/tenants','/service/api/status','/service/api/endpoints','/service/api/sources','/service/api/delta']
            for api in paths:
                response=run('exec',name,'curl','-sS','-w','\n%{http_code}','-H','X-Auth-Request-Email: operator@example.test','-H','X-Auth-Request-Groups: collector.admin','http://localhost:8080'+api).stdout
                body,status=response.rsplit('\n',1)
                assert status=='200',(api,status,body)
                data=json.loads(body)
                if api=='/api/scheduler':
                    assert len(data['configuration']['jobs'])==8
                    assert data['effective_enabled'] is False
                    denied=run('exec',name,'curl','-s','-o','/dev/null','-w','%{http_code}','-H','X-Auth-Request-Email: viewer@example.test','-H','X-Auth-Request-Groups: collector.viewer','http://localhost:8080'+api).stdout
                    assert denied=='403',denied
                    result['schedulerDefaultsDisabledAndViewerDenied']='passed'
                if api=='/api/insights/dashboard/groups':
                    result['groupActivityEmptyEvidenceResponse']='passed'
                    psql("INSERT INTO permission_policies(subject_type,subject,permissions,additive,updated_by) VALUES('user','report-reader@example.test','[\"insights.read\",\"evidence.read\",\"collection.read\"]',false,'local-fixture');")
                    denied=run('exec',name,'curl','-sS','-w','\n%{http_code}','-H','X-Auth-Request-Email: report-reader@example.test','-H','X-Auth-Request-Groups: collector.viewer','http://localhost:8080'+api).stdout
                    denied_body,denied_status=denied.rsplit('\n',1)
                    assert denied_status=='403',(denied_status,denied_body)
                    assert 'This role cannot use this API contract' not in denied_body,denied_body
                    result['groupActivityRequiresAdPermission']='passed'
            if command=='serve-service':
                def http(method,path,payload=None):
                    args=['exec',name,'curl','-sS','-w','\n%{http_code}','-X',method,
                          '-H','X-Auth-Request-Email: operator@example.test','-H','X-Auth-Request-Groups: collector.admin',
                          '-H','X-Requested-With: software-asset-manager','-H','X-Forwarded-Proto: https',
                          '-H','Origin: https://localhost:8080','-H','Content-Type: application/json']
                    if payload is not None: args+=['--data-binary',json.dumps(payload)]
                    body,code=run(*args,'http://localhost:8080'+path).stdout.rsplit('\n',1)
                    return int(code),body
                path='/service/api/configuration-profiles/m365'
                assert http('GET',path)[0]==403,'Admin must not inherit Collector Editor'
                psql("INSERT INTO permission_policies(subject_type,subject,permissions,additive,updated_by) VALUES('user','operator@example.test','[\"collection.read\",\"collection.sources.edit\"]',true,'local-fixture');")
                code,body=http('GET',path); assert code==200,(code,body)
                sections=json.loads(body)['sections']
                section=next(s for s in sections if s['kind']=='collection scope')
                scope=section['configuration']; assert scope['settings']['periods']==['D7']
                assert scope['api_calls'],'Compiled recipe catalog missing'
                scope['settings']['periods']=['D30','D7']  # API stores canonical sorted periods.
                preview={'kind':'collection scope','version':section['version'],'configuration':scope}
                code,body=http('POST',path+'/preview',preview); assert code==200,(code,body)
                saved={'version':section['version'],'scope':scope}
                code,body=http('PUT','/service/api/collector-scopes/m365',saved); assert code==200,(code,body)
                assert http('PUT','/service/api/collector-scopes/m365',saved)[0]==409
                code,body=http('GET',path); assert code==200,(code,body)
                current=next(s for s in json.loads(body)['sections'] if s['kind']=='collection scope')
                assert current['version']==section['version']+1
                assert current['configuration']==scope,'Full recipe profile must round trip'
                counts=psql("SELECT count(*) FROM collection.runs; SELECT count(*) FROM source_documents; SELECT count(*) FROM audit WHERE entity_type='collector-scope';").stdout.strip().splitlines()
                assert counts==['0','0','1'],counts
                code,body=http('GET','/service/api/jamf'); assert code==200,(code,body)
                assert json.loads(body)['connection'] is None
                result['collectorEditorExplicitGrant']='passed'
                result['profilePreviewRoundTripAndStaleConflict']='passed'
                result['configurationDoesNotCollect']='passed'
                result['unconfiguredJamfStatus']='passed'
        result["managementTabsServed"]=12; result["anonymousManagementDenied"]="passed"
        result['managementReadApis']=12
        pathlib.Path(a.report).write_text(json.dumps(result,indent=2))
        print(json.dumps(result))
    finally:
        for name in reversed(names): run("rm","-f",name,check=False)
        run("network","rm",net,check=False)
        remaining=run("ps","-a","--filter","name="+net,"--format","{{.Names}}").stdout.strip()
        if remaining: raise RuntimeError("Owned test containers remain: "+remaining)
if __name__=="__main__": main()

