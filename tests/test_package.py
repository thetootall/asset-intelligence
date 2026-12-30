import importlib.util,json,pathlib,sys,unittest,uuid
from unittest.mock import patch
ROOT=pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/"scripts"))
import configure,render,resolve_permissions
spec=importlib.util.spec_from_file_location("resolver",ROOT/"gateway/group_resolver.py")
resolver=importlib.util.module_from_spec(spec); spec.loader.exec_module(resolver)
class PackageTests(unittest.TestCase):
    def setUp(self):
        self.config=json.loads((ROOT/"config/example.json").read_text())
        self.phases=render.render(self.config)
    def test_example_cannot_be_deployed(self):
        with self.assertRaises(ValueError): render.validate(self.config)
        render.validate(self.config,True)
    def test_no_implicit_collection_or_scheduling(self):
        text=json.dumps(self.phases)
        self.assertNotIn('"delta-start"',text); self.assertNotIn('"scheduled-sync"',text); self.assertNotIn('"kind": "CronJob"',text)
        envs=[r["spec"]["template"]["spec"]["containers"][0]["env"] for r in self.phases["30-runtime"] if r["kind"]=="Deployment" and r["metadata"]["name"].startswith("software-asset")]
        for values in envs: self.assertIn({"name":"NIGHTLY_COLLECTION_ENABLED","value":"false"},values)
    def test_existing_binary_roles_and_same_digest(self):
        deployments={r["metadata"]["name"]:r for r in self.phases["30-runtime"] if r["kind"]=="Deployment"}
        for name,command in [("software-asset-manager","serve"),("software-asset-manager-service","serve-service")]:
            p=deployments[name]["spec"]["template"]["spec"]; self.assertEqual(p["containers"][0]["args"],[command]); self.assertEqual(p["containers"][0]["image"],self.config["webImage"])
        self.assertFalse(deployments["software-asset-manager"]["spec"]["template"]["spec"]["automountServiceAccountToken"])
        self.assertTrue(deployments["software-asset-manager-service"]["spec"]["template"]["spec"]["automountServiceAccountToken"])
    def test_worker_and_rbac_contract(self):
        names={(x["kind"],x["metadata"]["name"]) for x in self.phases["00-prerequisites"]}
        for kind,name in [("ServiceAccount","software-asset-manager-entra-collector"),("PersistentVolumeClaim","software-asset-manager-delta")]: self.assertIn((kind,name),names)
        role=next(x for x in self.phases["00-prerequisites"] if x["kind"]=="Role")
        self.assertFalse(any("*" in v for r in role["rules"] for v in r.values()))
    def test_migration_gate_and_distinct_bootstrap_identity(self):
        for phase in ["10-bootstrap","20-migrate"]:
            self.assertEqual(len(self.phases[phase]),1); self.assertEqual(self.phases[phase][0]["kind"],"Job")
        self.assertEqual(self.phases["10-bootstrap"][0]["spec"]["template"]["spec"]["serviceAccountName"],"collector-bootstrap")
        self.assertNotIn("database-admin-password",json.dumps(self.phases["30-runtime"]))
    def test_mcp_route_is_separate(self):
        nginx=(ROOT/"kubernetes/nginx.conf.template").read_text()
        section=nginx.split("location = /mcp {")[1].split("location = /.well-known")[0]
        self.assertNotIn("browser-auth",section); self.assertIn('X-Auth-Request-Email ""',section)
        self.assertIn("Authorization $http_authorization",section); self.assertIn("proxy_pass http://resolver/auth",nginx)
    def test_source_build_excludes_seed_and_has_edition_guard(self):
        source=(ROOT/"scripts/prepare_source.py").read_text()
        self.assertIn('original.index("INSERT INTO platform_portfolio_approval_seeds")',source)
        self.assertIn("collector_deployment_edition",source); self.assertIn('option_env!("SAM_RECIPIENT_BUILD")',source)
    def test_permission_resolution_requires_enabled_application_roles(self):
        app="00000003-0000-0000-c000-000000000000"; names=resolve_permissions.requested(["entra"])[app]
        sp={"id":str(uuid.uuid4()),"appId":app,"appRoles":[{"id":str(uuid.uuid4()),"value":n,"isEnabled":True,"allowedMemberTypes":["Application"]} for n in names]}
        resolved=resolve_permissions.resolve(["entra"],lambda _:sp); self.assertEqual(len(resolved[0]["roles"]),len(names))
        sp["appRoles"][0]["isEnabled"]=False
        with self.assertRaises(ValueError): resolve_permissions.resolve(["entra"],lambda _:sp)
    def test_permissions_fail_for_missing_base(self):
        with self.assertRaises(ValueError): resolve_permissions.resolve(["devices"],lambda _: {})
    def test_resolver_trusts_only_oauth_response(self):
        response=(202,{"X-Auth-Request-Email":"person@example.test","X-Auth-Request-Groups":"collector.viewer"},b"")
        with patch.object(resolver,"request",return_value=response) as call,patch.object(resolver,"groups",return_value=["group-id"]):
            email,groups,cookie=resolver.authorize("session")
        self.assertEqual(email,"person@example.test"); self.assertIn("group-id",groups)
        self.assertEqual(call.call_args.args[1],{"Cookie":"session","X-Forwarded-Proto":"https"})
    def test_group_failure_never_becomes_successful_empty(self):
        with patch.object(resolver,"request",return_value=(202,{"X-Auth-Request-Email":"person@example.test","X-Auth-Request-Groups":"collector.admin"},b"")),patch.object(resolver,"groups",side_effect=ValueError("unavailable")):
            with self.assertRaises(ValueError): resolver.authorize("session")
    def test_group_page_cannot_escalate_role_or_exfiltrate_token(self):
        resolver.CACHE.clear()
        first={"value":[{"id":"11111111-1111-1111-1111-111111111111","displayName":"collector.admin"}]}
        with patch.object(resolver,"token",return_value="test-token"),patch.object(resolver,"request",return_value=(200,{},json.dumps(first).encode())):
            groups=resolver.groups("person@example.test")
        self.assertNotIn("collector.admin",groups)
        resolver.CACHE.clear(); first["@odata.nextLink"]="https://attacker.invalid/page"
        with patch.object(resolver,"token",return_value="test-token"),patch.object(resolver,"request",return_value=(200,{},json.dumps(first).encode())) as call:
            with self.assertRaises(ValueError): resolver.groups("person@example.test")
            self.assertEqual(call.call_count,1)
    def test_entrypoint_defaults_to_local_build(self):
        text=(ROOT/"scripts/Invoke-Deployment.ps1").read_text()
        self.assertIn("[string]$Stage='Build'",text); self.assertIn("if(-not $Apply){throw",text)
        self.assertIn("--kubeconfig",text); self.assertIn("--context",text)
    def test_changed_image_uses_new_migration_job(self):
        before=self.phases['20-migrate'][0]['metadata']['name']
        self.config['webImage']=self.config['webImage'].replace('0'*64,'1'*64)
        after=render.render(self.config)['20-migrate'][0]['metadata']['name']
        self.assertNotEqual(before,after)
        self.assertEqual(after,render.render(self.config)['20-migrate'][0]['metadata']['name'])
    def test_redirect_cannot_impersonate_loopback(self):
        self.config['mcpClients']=[{'kind':'public','name':'client','redirectUris':['http://localhost.attacker.invalid/callback']}]
        with self.assertRaises(ValueError): render.validate(self.config,True)
        self.config['mcpClients'][0]['redirectUris']=['http://localhost:8765/callback']
        render.validate(self.config,True)
    def test_independent_worker_pin_keeps_web_and_migration_stable(self):
        self.config['collectorImage']=self.config['collectorImage'].replace('0'*64,'2'*64)
        changed=render.render(self.config)
        self.assertEqual(changed['20-migrate'],self.phases['20-migrate'])
        controller=next(x for x in changed['30-runtime'] if x['kind']=='Deployment' and x['metadata']['name']=='software-asset-manager-service')
        container=controller['spec']['template']['spec']['containers'][0]
        self.assertEqual(container['image'],self.config['collectorImage'])
        self.assertIn({'name':'DELTA_JOB_IMAGE','value':self.config['collectorImage']},container['env'])
    def test_mcp_groups_map_to_browser_roles_without_granting_source_editor(self):
        web=next(x for x in self.phases['30-runtime'] if x['kind']=='Deployment' and x['metadata']['name']=='software-asset-manager')
        values={v['name']:v.get('value') for v in web['spec']['template']['spec']['containers'][0]['env']}
        for role in ['Admin','Editor','Viewer']:
            self.assertEqual(values['MCP_'+role.upper()+'_GROUP_ID'],self.config['identities']['mcp'+role+'GroupId'])
            self.assertEqual(values[role.upper()+'_GROUP'],'collector.'+role.lower())
        self.assertNotIn('collection.sources.edit',json.dumps(self.phases))
        self.config['identities']['mcpViewerGroupId']=self.config['identities']['mcpAdminGroupId']
        with self.assertRaises(ValueError): render.validate(self.config,True)
    def test_old_single_image_config_requires_explicit_conversion(self):
        self.config['schemaVersion']=1
        with self.assertRaises(ValueError): render.validate(self.config,True)
    def test_each_application_pin_requires_digest(self):
        for key in ['webImage','collectorImage']:
            old=self.config[key]; self.config[key]='collector:latest'
            with self.assertRaises(ValueError): render.validate(self.config,True)
            self.config[key]=old
    def test_availability_keeps_one_replica_during_disruption_and_two_during_rollout(self):
        for name in ['software-asset-manager','software-asset-manager-service']:
            deployment=next(r for r in self.phases['30-runtime'] if r['kind']=='Deployment' and r['metadata']['name']==name)
            budget=next(r for r in self.phases['30-runtime'] if r['kind']=='PodDisruptionBudget' and r['metadata']['name']==name)
            self.assertEqual(deployment['spec']['replicas'],2)
            self.assertEqual(deployment['spec']['strategy']['rollingUpdate'],{'maxUnavailable':0,'maxSurge':1})
            spec=deployment['spec']['template']['spec']
            rule=spec['affinity']['podAntiAffinity']['requiredDuringSchedulingIgnoredDuringExecution'][0]
            self.assertEqual(rule['topologyKey'],'kubernetes.io/hostname')
            labels=deployment['spec']['template']['metadata']['labels']
            for key,value in rule['labelSelector']['matchLabels'].items(): self.assertEqual(labels[key],value)
            self.assertEqual(budget['spec']['selector'],rule['labelSelector'])
            self.assertEqual(budget['spec']['minAvailable'],1)
    def test_two_nodes_or_old_schema_cannot_silently_select_new_placement(self):
        self.config['nodeCount']=2
        with self.assertRaises(ValueError): render.validate(self.config,True)
        self.config['nodeCount']=3; self.config['schemaVersion']=2
        with self.assertRaises(ValueError): render.validate(self.config,True)
    def answer(self,*answers,config=None):
        example=json.loads((ROOT/"config/example.json").read_text())
        with patch("builtins.input",side_effect=answers),patch("builtins.print"): return configure.collect(config or example,example)
    def test_configure_asks_for_names_and_rejects_bad_or_sample_answers(self):
        c=self.answer("","Contoso","Asset Intelligence","Bad_Prefix","collectorlab","contoso-ai","","","collector.example.com","assets.contoso.com","n")
        self.assertEqual([c[k] for k in ["rootDisplayName","applicationName","prefix","location","resourceGroup","hostname","resourceNames"]],
            ["Contoso","Asset Intelligence","contoso-ai","centralus","rg-contoso-ai","assets.contoso.com",{}])
        render.validate(c,True)
    def test_configure_overrides_and_resets_individual_resource_names(self):
        base=["Contoso","","contoso","","","assets.contoso.com","y"]
        c=self.answer(*base,"vnet-assets-prod","","","Bad-Registry","crcontosoassets","","kv-assets","kv-assets","kv-assets-boot")
        self.assertEqual(c["resourceNames"],{"virtualNetwork":"vnet-assets-prod","containerRegistry":"crcontosoassets","runtimeVault":"kv-assets","bootstrapVault":"kv-assets-boot"})
        again=self.answer("","","","","","","y","auto","","","","","","",config=c)
        self.assertNotIn("virtualNetwork",again["resourceNames"]); self.assertEqual(again["resourceNames"]["runtimeVault"],"kv-assets")
        self.assertEqual({k:again[k] for k in configure.DECISIONS},{k:c[k] for k in configure.DECISIONS})
    def test_sample_and_invalid_names_cannot_be_deployed(self):
        with self.assertRaisesRegex(ValueError,"Stage Configure"): configure.require_chosen_names(self.config)
        for names in [{"runtimeVault":"a--b"},{"runtimeVault":"kv-same","bootstrapVault":"kv-same"},{"unknown":"x"},{"containerRegistry":"has-hyphen"}]:
            with self.assertRaises(ValueError): render.validate(dict(self.config,resourceNames=names),True)
    def test_config_without_new_naming_fields_still_works(self):
        for key in ["applicationName","resourceNames"]: self.config.pop(key)
        render.validate(self.config,True); self.assertIn("collectorlab Collector admin",configure.plan(self.config))
    def test_name_defaults_and_override_keys_match_bicep(self):
        bicep=(ROOT/"bicep/main.bicep").read_text()
        for key in configure.RESOURCES: self.assertIn("resourceNames.?"+key+" ??",bicep)
        self.assertEqual(bicep.count("resourceNames.?"),len(configure.RESOURCES))
if __name__=="__main__": unittest.main(verbosity=2)

