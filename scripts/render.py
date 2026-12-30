"""Render Kubernetes resources locally. No kubectl, Azure login or cloud writes."""
import argparse, hashlib, ipaddress, json, pathlib, re, uuid
from urllib.parse import urlsplit
from prepare_source import PIN
from resolve_permissions import requested
from configure import require_chosen_names, validate_names
ROOT=pathlib.Path(__file__).resolve().parents[1]
NS="software-asset-manager"
def validate(c, example=False):
    if c.get("schemaVersion")!=3: raise ValueError("Use the v3 configuration with explicit webImage, collectorImage and nodeCount")
    if type(c.get('nodeCount')) is not int or not 3<=c['nodeCount']<=20: raise ValueError('nodeCount must be 3..20 for two replicas and a strict anti-affinity surge')
    if c.get("edition")!="recipient-v1": raise ValueError("Recipient edition required")
    if c.get("sourceCommit")!=PIN: raise ValueError("Source lock mismatch")
    requested(c["collectionProfiles"])
    validate_names(c)
    if not re.fullmatch(r"[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?",c["hostname"]) or "." not in c["hostname"]: raise ValueError("Invalid hostname")
    for key in ["identityTenantId","subscriptionId"]: uuid.UUID(c[key])
    for key in ["aksAdminGroupObjectIds","ownerObjectIds","administratorObjectIds"]:
        if not c[key]: raise ValueError(key+" must not be empty")
        for value in c[key]: uuid.UUID(value)
    for key in ["editorObjectIds","viewerObjectIds"]:
        for value in c[key]: uuid.UUID(value)
    for value in c['identities'].values():
        if value.startswith('https://'): continue
        uuid.UUID(value)
    for key in ['runtimeIdentityClientId','bootstrapIdentityClientId']: uuid.UUID(c['runtime'][key])
    for cidr in c["operatorCidrs"]:
        if ipaddress.ip_network(cidr).prefixlen==0: raise ValueError("Unrestricted operator CIDR")
    if not c["operatorCidrs"]: raise ValueError("Operator CIDRs required")
    if not 1<=c["collectionConcurrency"]<=8: raise ValueError("Concurrency must be 1..8")
    for key in ["webImage","collectorImage"]:
        if not re.fullmatch(r"[a-z0-9./:_-]+@sha256:[0-9a-f]{64}",c[key]): raise ValueError(key+" digest required")
    groups=[c['identities'][key] for key in ['mcpAdminGroupId','mcpEditorGroupId','mcpViewerGroupId']]
    if len(set(groups))!=3: raise ValueError("MCP access groups must be distinct")
    names=set()
    for client in c["mcpClients"]:
        if client["kind"] not in ("public","web") or not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}",client["name"]) or client["name"] in names: raise ValueError("Invalid or duplicate MCP client")
        names.add(client["name"])
        if not client["redirectUris"]: raise ValueError("Exact MCP redirect required")
        for uri in client["redirectUris"]:
            parsed=urlsplit(uri)
            if "*" in uri or not parsed.hostname or parsed.username or parsed.fragment or not (parsed.scheme=="https" or client["kind"]=="public" and parsed.scheme=="http" and parsed.hostname in ("localhost","127.0.0.1","::1")): raise ValueError("Invalid client redirect")
    if not example:
        require_chosen_names(c)
        raw=json.dumps(c)
        if "example.com" in raw or "00000000-0000-" in raw or "REPLACE_" in raw or "203.0.113." in raw or "sha256:"+"0"*64 in raw:
            raise ValueError("Example values remain. --example is offline rendering only.")
        for value in c["images"].values():
            if not re.fullmatch(r"[a-z0-9./:_-]+@sha256:[0-9a-f]{64}",value): raise ValueError("Pin supporting images by digest before deployment")
def obj(kind,name,spec=None,api="v1",**extra):
    result={"apiVersion":api,"kind":kind,"metadata":{"name":name,"namespace":NS}}
    if spec is not None: result["spec"]=spec
    result.update(extra); return result
def env(values): return [{"name":k,"value":str(v)} for k,v in values.items()]
def csi(name): return {"name":"secrets","csi":{"driver":"secrets-store.csi.k8s.io","readOnly":True,"volumeAttributes":{"secretProviderClass":name}}}
def security(): return {"allowPrivilegeEscalation":False,"readOnlyRootFilesystem":True,"capabilities":{"drop":["ALL"]}}
def service(name,port=80,target=8080,extra=None):
    spec={"selector":{"app":name},"ports":[{"name":"http","port":port,"targetPort":target}]}
    spec.update(extra or {}); return obj("Service",name,spec)
def pod(name,image,args,sa,environment,volumes=None,mounts=None):
    container={"name":name,"image":image,"args":args,"env":env(environment),"securityContext":security(),"resources":{"requests":{"cpu":"100m","memory":"128Mi"},"limits":{"cpu":"1","memory":"512Mi"}}}
    if mounts: container["volumeMounts"]=mounts
    return {"metadata":{"labels":{"app":name,"azure.workload.identity/use":"true"}},"spec":{"serviceAccountName":sa,"automountServiceAccountToken":False,"securityContext":{"runAsNonRoot":True,"runAsUser":10001,"runAsGroup":10001,"fsGroup":10001,"seccompProfile":{"type":"RuntimeDefault"}},"containers":[container],"volumes":volumes or []}}
def spc(name,vault,client,tenant,names,sync=None):
    spec={"provider":"azure","parameters":{"usePodIdentity":"false","clientID":client,"keyvaultName":vault,"tenantId":tenant,"objects":"array:\n"+"".join("  - |\n    objectName: "+n+"\n    objectType: secret\n    objectVersion: \"\"\n" for n in names)}}
    if sync: spec["secretObjects"]=sync
    return obj("SecretProviderClass",name,spec,api="secrets-store.csi.x-k8s.io/v1")
def render(c):
    r,i=c["runtime"],c["identities"]
    pre=[{"apiVersion":"v1","kind":"Namespace","metadata":{"name":NS,"labels":{"pod-security.kubernetes.io/enforce":"restricted"}}}]
    for name in ["software-asset-manager","software-asset-manager-service","collector-gateway","collector-oauth","collector-bootstrap","software-asset-manager-entra-collector"]:
        identity=i["collectorClientId"] if name.endswith("entra-collector") else r["bootstrapIdentityClientId"] if name=="collector-bootstrap" else r["runtimeIdentityClientId"]
        sa=obj("ServiceAccount",name,automountServiceAccountToken=name=="software-asset-manager-service")
        sa["metadata"]["annotations"]={"azure.workload.identity/client-id":identity,"azure.workload.identity/tenant-id":c["identityTenantId"]}
        pre.append(sa)
    resolver_sa=obj("ServiceAccount","collector-resolver",automountServiceAccountToken=False)
    resolver_sa["metadata"]["annotations"]={"azure.workload.identity/client-id":i["resolverClientId"],"azure.workload.identity/tenant-id":c["identityTenantId"]}
    pre.append(resolver_sa)
    pre.append(obj("ConfigMap","collector-resolver",data={"group_resolver.py":(ROOT/"gateway/group_resolver.py").read_text()}))
    pre += [spc("collector-runtime",r["runtimeVaultName"],r["runtimeIdentityClientId"],c["identityTenantId"],["database-url"],[{"secretName":"software-asset-manager-runtime","type":"Opaque","data":[{"objectName":"database-url","key":"DATABASE_URL"}]}]),
            spc("collector-bootstrap",r["bootstrapVaultName"],r["bootstrapIdentityClientId"],c["identityTenantId"],["database-admin-password","database-runtime-password"]),
            spc("collector-oauth",r["runtimeVaultName"],r["runtimeIdentityClientId"],c["identityTenantId"],["browser-client-secret","oauth-cookie-secret"],[{"secretName":"collector-oauth","type":"Opaque","data":[{"objectName":"browser-client-secret","key":"client-secret"},{"objectName":"oauth-cookie-secret","key":"cookie-secret"}]}]),
            spc("collector-tls",r["runtimeVaultName"],r["runtimeIdentityClientId"],c["identityTenantId"],["tls-certificate","tls-key"])]
    for name,size in [("software-asset-manager-delta","100Gi"),("software-asset-manager-sources","10Gi")]:
        pre.append(obj("PersistentVolumeClaim",name,{"accessModes":["ReadWriteMany"],"storageClassName":"azurefile-csi","resources":{"requests":{"storage":size}}}))
    pre.append(obj("Role","collector-job-launcher",api="rbac.authorization.k8s.io/v1",rules=[
        {"apiGroups":[""],"resources":["pods"],"verbs":["get","list"]},
        {"apiGroups":["apps"],"resources":["deployments"],"resourceNames":["software-asset-manager-service"],"verbs":["get"]},
        {"apiGroups":["batch"],"resources":["jobs"],"verbs":["get","create","delete"]},
        {"apiGroups":["batch"],"resources":["cronjobs"],"verbs":["get","list","create","patch","delete"]}]))
    pre.append(obj("RoleBinding","collector-job-launcher",api="rbac.authorization.k8s.io/v1",roleRef={"apiGroup":"rbac.authorization.k8s.io","kind":"Role","name":"collector-job-launcher"},subjects=[{"kind":"ServiceAccount","name":"software-asset-manager-service","namespace":NS}]))
    pre.append(obj("ConfigMap","collector-bootstrap",data={n:(ROOT/"bootstrap"/n).read_text() for n in ["bootstrap.sql","bootstrap.sh"]}))
    pre.append(obj("ConfigMap","collector-gateway",data={"nginx.conf":(ROOT/"kubernetes/nginx.conf.template").read_text().replace("@@HOSTNAME@@",c["hostname"]),"browser-auth.conf":(ROOT/"kubernetes/browser-auth.conf").read_text().replace("@@HOSTNAME@@",c["hostname"])}))
    # Both pod label schemes are needed: application-launched worker Jobs use the upstream label.
    pre.append(obj("NetworkPolicy","default-deny",{"podSelector":{},"policyTypes":["Ingress","Egress"]},api="networking.k8s.io/v1"))
    pre.append(obj("NetworkPolicy","required-egress",{"podSelector":{},"policyTypes":["Egress"],"egress":[
        {"to":[{"namespaceSelector":{"matchLabels":{"kubernetes.io/metadata.name":"kube-system"}}}],"ports":[{"protocol":"UDP","port":53},{"protocol":"TCP","port":53}]},
        {"to":[{"ipBlock":{"cidr":r["databaseSubnetCidr"]}}],"ports":[{"protocol":"TCP","port":5432}]},
        {"ports":[{"protocol":"TCP","port":443}]}]},api="networking.k8s.io/v1"))
    for name,target,port in [("gateway-to-web","software-asset-manager",8080),("gateway-to-controller","software-asset-manager-service",8080),("gateway-to-oauth","collector-oauth",4180)]:
        pre.append(obj("NetworkPolicy",name,{"podSelector":{"matchLabels":{"app":target}},"policyTypes":["Ingress"],"ingress":[{"from":[{"podSelector":{"matchLabels":{"app":"collector-gateway"}}}],"ports":[{"protocol":"TCP","port":port}]}]},api="networking.k8s.io/v1"))
    pre.append(obj("NetworkPolicy","gateway-egress",{"podSelector":{"matchLabels":{"app":"collector-gateway"}},"policyTypes":["Egress"],"egress":[{"to":[{"podSelector":{}}],"ports":[{"port":8080,"protocol":"TCP"},{"port":4180,"protocol":"TCP"}]}]},api="networking.k8s.io/v1"))
    pre.append(obj("NetworkPolicy","gateway-ingress",{"podSelector":{"matchLabels":{"app":"collector-gateway"}},"policyTypes":["Ingress"],"ingress":[{"ports":[{"port":8080,"protocol":"TCP"},{"port":8443,"protocol":"TCP"}]}]},api="networking.k8s.io/v1"))
    pre.append(obj("NetworkPolicy","resolver-ingress",{"podSelector":{"matchLabels":{"app":"collector-resolver"}},"policyTypes":["Ingress"],"ingress":[{"from":[{"podSelector":{"matchLabels":{"app":"collector-gateway"}}}],"ports":[{"port":8081,"protocol":"TCP"}]}]},api="networking.k8s.io/v1"))
    pre.append(obj("NetworkPolicy","resolver-oauth",{"podSelector":{"matchLabels":{"app":"collector-oauth"}},"policyTypes":["Ingress"],"ingress":[{"from":[{"podSelector":{"matchLabels":{"app":"collector-resolver"}}}],"ports":[{"port":4180,"protocol":"TCP"}]}]},api="networking.k8s.io/v1"))
    pre.append(obj("NetworkPolicy","resolver-egress",{"podSelector":{"matchLabels":{"app":"collector-resolver"}},"policyTypes":["Egress"],"egress":[{"to":[{"podSelector":{"matchLabels":{"app":"collector-oauth"}}}],"ports":[{"port":4180,"protocol":"TCP"}]}]},api="networking.k8s.io/v1"))
    pre.append(obj("NetworkPolicy","gateway-resolver",{"podSelector":{"matchLabels":{"app":"collector-gateway"}},"policyTypes":["Egress"],"egress":[{"to":[{"podSelector":{"matchLabels":{"app":"collector-resolver"}}}],"ports":[{"port":8081,"protocol":"TCP"}]}]},api="networking.k8s.io/v1"))
    # Bootstrap owns no collector credentials and never runs collection.
    bp=pod("collector-bootstrap",c["images"]["postgres"],["/bin/sh","/bootstrap/bootstrap.sh"],"collector-bootstrap",{"PGHOST":r["databaseHost"],"PGDATABASE":"software_asset_manager","PGUSER":"sam_bootstrap_admin","PGSSLMODE":"verify-full","PGSSLROOTCERT":"/etc/ssl/certs/ca-certificates.crt"},[csi("collector-bootstrap"),{"name":"bootstrap","configMap":{"name":"collector-bootstrap"}},{"name":"tmp","emptyDir":{}}],[{"name":"secrets","mountPath":"/bootstrap-secrets","readOnly":True},{"name":"bootstrap","mountPath":"/bootstrap","readOnly":True},{"name":"tmp","mountPath":"/tmp"}])
    bp["spec"]["containers"][0]["command"]=["/bin/sh"]; bp["spec"]["containers"][0]["args"]=["/bootstrap/bootstrap.sh"]
    config_hash=hashlib.sha256(json.dumps([x for x in pre if x["kind"]=="ConfigMap"],sort_keys=True).encode()).hexdigest()
    def job(name,podspec):
        podspec["spec"]["restartPolicy"]="Never"
        digest=hashlib.sha256((json.dumps(podspec,sort_keys=True)+config_hash).encode()).hexdigest()[:12]
        return obj("Job",name+"-"+digest,{"backoffLimit":0,"activeDeadlineSeconds":7200,"template":podspec},api="batch/v1")
    bootstrap=[job("collector-bootstrap-v1",bp)]
    common={"APP_ENV":"production","AUTH_MODE":"proxy","READ_ONLY":"false","NIGHTLY_COLLECTION_ENABLED":"false","COLLECTION_CONCURRENCY":str(c["collectionConcurrency"]),"ADMIN_GROUP":"collector.admin","EDITOR_GROUP":"collector.editor","VIEWER_GROUP":"collector.viewer","SAM_ROOT_DISPLAY_NAME":c["rootDisplayName"]}
    mount=[{"name":"secrets","mountPath":"/runtime-secrets","readOnly":True},{"name":"tmp","mountPath":"/tmp"}]
    volumes=[csi("collector-runtime"),{"name":"tmp","emptyDir":{"sizeLimit":"512Mi"}}]
    db={"name":"DATABASE_URL","valueFrom":{"secretKeyRef":{"name":"software-asset-manager-runtime","key":"DATABASE_URL"}}}
    migration=pod("collector-migrate",c["webImage"],["migrate"],"software-asset-manager",common,volumes,mount)
    migration["spec"]["containers"][0]["env"].append(db)
    migrate=[job("collector-migrate-v1",migration)]
    apps=[]
    rp=pod("collector-resolver",c["images"]["python"],["/app/group_resolver.py"],"collector-resolver",{},[{"name":"script","configMap":{"name":"collector-resolver"}}],[{"name":"script","mountPath":"/app","readOnly":True}])
    rp["spec"]["containers"][0]["command"]=["python","-B"]
    rp["spec"]["containers"][0]["readinessProbe"]={"httpGet":{"path":"/healthz","port":8081}}
    apps += [obj("Deployment","collector-resolver",{"replicas":1,"selector":{"matchLabels":{"app":"collector-resolver"}},"template":rp},api="apps/v1"),service("collector-resolver",8081,8081)]
    for name,command in [("software-asset-manager","serve"),("software-asset-manager-service","serve-service")]:
        conf=dict(common,BIND_ADDR="0.0.0.0:8080")
        if command=="serve":
            conf.update(MCP_AUTH_TENANT_ID=c["identityTenantId"],MCP_RESOURCE_URL="https://"+c["hostname"]+"/mcp",MCP_AUDIENCE=i["mcpClientId"],MCP_SCOPE="mcp.read")
            conf.update(MCP_ADMIN_GROUP_ID=i['mcpAdminGroupId'],MCP_EDITOR_GROUP_ID=i['mcpEditorGroupId'],MCP_VIEWER_GROUP_ID=i['mcpViewerGroupId'])
        else: conf.update(DELTA_JOB_IMAGE=c["collectorImage"],SOURCE_DIRECTORY="/sources")
        p=pod(name,c["webImage"] if command=="serve" else c["collectorImage"],[command],name,conf,list(volumes),list(mount))
        p["spec"]["automountServiceAccountToken"]=command=="serve-service"
        if command=="serve-service":
            p["spec"]["volumes"].append({"name":"sources","persistentVolumeClaim":{"claimName":"software-asset-manager-sources","readOnly":True}})
            p["spec"]["containers"][0]["volumeMounts"].append({"name":"sources","mountPath":"/sources","readOnly":True})
        container=p["spec"]["containers"][0]; container["env"].append(db)
        container["ports"]=[{"containerPort":8080,"name":"http"}]
        container["resources"]={"requests":{"cpu":"250m","memory":"1Gi"},"limits":{"cpu":"1","memory":"2Gi"}}
        container["readinessProbe"]={"httpGet":{"path":"/readyz","port":8080},"periodSeconds":10,"timeoutSeconds":5}
        container["startupProbe"]={"httpGet":{"path":"/healthz","port":8080},"periodSeconds":5,"failureThreshold":120}
        container["livenessProbe"]={"httpGet":{"path":"/healthz","port":8080},"periodSeconds":20}
        # Launcher looks for this exact deployment name, not a new stripped web application.
        p["metadata"]["labels"]["app.kubernetes.io/name"]=name
        p['spec']['affinity']={'podAntiAffinity':{'requiredDuringSchedulingIgnoredDuringExecution':[{'labelSelector':{'matchLabels':{'app.kubernetes.io/name':name}},'topologyKey':'kubernetes.io/hostname'}]}}
        apps += [obj("Deployment",name,{"replicas":2,"strategy":{"type":"RollingUpdate","rollingUpdate":{"maxUnavailable":0,"maxSurge":1}},"selector":{"matchLabels":{"app":name}},"template":p},api="apps/v1"),service(name),
                 obj('PodDisruptionBudget',name,{'minAvailable':1,'selector':{'matchLabels':{'app.kubernetes.io/name':name}}},api='policy/v1')]
    oauthenv={"OAUTH2_PROXY_PROVIDER":"oidc","OAUTH2_PROXY_CLIENT_ID":i["browserClientId"],"OAUTH2_PROXY_OIDC_ISSUER_URL":"https://login.microsoftonline.com/"+c["identityTenantId"]+"/v2.0","OAUTH2_PROXY_REDIRECT_URL":"https://"+c["hostname"]+"/oauth2/callback","OAUTH2_PROXY_OIDC_GROUPS_CLAIM":"roles","OAUTH2_PROXY_OIDC_EMAIL_CLAIM":"preferred_username","OAUTH2_PROXY_SCOPE":"openid profile email","OAUTH2_PROXY_EMAIL_DOMAINS":"*","OAUTH2_PROXY_ALLOWED_GROUPS":"collector.admin,collector.editor,collector.viewer","OAUTH2_PROXY_HTTP_ADDRESS":"0.0.0.0:4180","OAUTH2_PROXY_UPSTREAMS":"static://202","OAUTH2_PROXY_REVERSE_PROXY":"true","OAUTH2_PROXY_SET_XAUTHREQUEST":"true","OAUTH2_PROXY_COOKIE_SECURE":"true","OAUTH2_PROXY_COOKIE_NAME":"__Host-collector","OAUTH2_PROXY_COOKIE_SAMESITE":"lax","OAUTH2_PROXY_COOKIE_EXPIRE":"1h","OAUTH2_PROXY_COOKIE_REFRESH":"0","OAUTH2_PROXY_CODE_CHALLENGE_METHOD":"S256","OAUTH2_PROXY_INSECURE_OIDC_SKIP_NONCE":"false","OAUTH2_PROXY_SKIP_CLAIMS_FROM_PROFILE_URL":"true"}
    op=pod("collector-oauth",c["images"]["oauth2Proxy"],[],"collector-oauth",oauthenv,[csi("collector-oauth")],[{"name":"secrets","mountPath":"/oauth-secrets","readOnly":True}])
    for name,key in [("OAUTH2_PROXY_CLIENT_SECRET","client-secret"),("OAUTH2_PROXY_COOKIE_SECRET","cookie-secret")]:
        op["spec"]["containers"][0]["env"].append({"name":name,"valueFrom":{"secretKeyRef":{"name":"collector-oauth","key":key}}})
    op["spec"]["containers"][0]["readinessProbe"]={"httpGet":{"path":"/ready","port":4180}}
    apps += [obj("Deployment","collector-oauth",{"replicas":1,"selector":{"matchLabels":{"app":"collector-oauth"}},"template":op},api="apps/v1"),service("collector-oauth",4180,4180)]
    gp=pod("collector-gateway",c["images"]["nginx"],["-c","/etc/nginx/nginx.conf","-g","daemon off;"],"collector-gateway",{},[csi("collector-tls"),{"name":"config","configMap":{"name":"collector-gateway"}},{"name":"tmp","emptyDir":{}}],[{"name":"secrets","mountPath":"/tls","readOnly":True},{"name":"config","mountPath":"/etc/nginx","readOnly":True},{"name":"tmp","mountPath":"/tmp"}])
    gp["spec"]["containers"][0]["command"]=["nginx"]
    gp["spec"]["containers"][0]["readinessProbe"]={"httpGet":{"path":"/healthz","port":8080}}
    apps.append(obj("Deployment","collector-gateway",{"replicas":1,"selector":{"matchLabels":{"app":"collector-gateway"}},"template":gp},api="apps/v1"))
    lb=service("collector-gateway",extra={"type":"LoadBalancer","externalTrafficPolicy":"Local","ports":[{"name":"http","port":80,"targetPort":8080},{"name":"https","port":443,"targetPort":8443}]})
    lb["metadata"]["annotations"]={"service.beta.kubernetes.io/azure-load-balancer-resource-group":c["resourceGroup"],"service.beta.kubernetes.io/azure-pip-name":r["publicIpName"]}
    apps.append(lb)
    for resource in apps:
        if resource["kind"]=="Deployment":
            resource["spec"]["template"]["metadata"].setdefault("annotations",{})["collector/config-sha256"]=config_hash
    return {"00-prerequisites":pre,"10-bootstrap":bootstrap,"20-migrate":migrate,"30-runtime":apps}
def main():
    p=argparse.ArgumentParser(description=__doc__); p.add_argument("--config",required=True); p.add_argument("--output"); p.add_argument("--example",action="store_true"); p.add_argument('--validate-inputs',action='store_true')
    a=p.parse_args(); c=json.loads(pathlib.Path(a.config).read_text()); validate(c,a.example or a.validate_inputs)
    if a.validate_inputs:
        base={k:c[k] for k in ['hostname','identityTenantId','subscriptionId','ownerObjectIds','administratorObjectIds','aksAdminGroupObjectIds','editorObjectIds','viewerObjectIds','operatorCidrs','kubernetesVersion','mcpClients']}
        raw=json.dumps(base)
        if any(token in raw for token in ['example.com','00000000-0000-','203.0.113.','REPLACE_']): raise ValueError('Recipient inputs still contain examples')
        require_chosen_names(c)
        print('Recipient input structure validated. No resources applied.'); return
    if not a.output: p.error('--output is required for rendering')
    out=pathlib.Path(a.output); out.mkdir(parents=True,exist_ok=True)
    for phase,items in render(c).items(): (out/(phase+".json")).write_text(json.dumps({"apiVersion":"v1","kind":"List","items":items},indent=2),encoding="utf-8")
    print("Rendered four local phases. No resources applied.")
if __name__=="__main__": main()


