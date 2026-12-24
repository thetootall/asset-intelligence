"""Resolve requested permission names to IDs, offline or via read-only Graph calls."""
import argparse,json,pathlib,subprocess,urllib.parse,urllib.request,uuid,shutil
ROOT=pathlib.Path(__file__).resolve().parents[1]
def requested(profiles):
    if "entra" not in profiles: raise ValueError("The base Entra profile is required for root users and browser groups")
    catalog=json.loads((ROOT/"config/permission-profiles.json").read_text()); apis={}
    for profile in profiles:
        if profile not in catalog: raise ValueError("Unknown permission profile: "+profile)
        for app,roles in catalog[profile].items(): apis.setdefault(app,set()).update(roles)
    return apis
def resolve(profiles,fetch):
    result=[]
    for app,names in sorted(requested(profiles).items()):
        sp=fetch(app); roles=[]
        if sp.get("appId")!=app: raise ValueError("Resource application mismatch")
        uuid.UUID(sp["id"])
        for name in sorted(names):
            matches=[r for r in sp["appRoles"] if r.get("value")==name and r.get("isEnabled") and "Application" in r.get("allowedMemberTypes",[])]
            if len(matches)!=1: raise ValueError("Missing or ambiguous application role: "+name)
            uuid.UUID(matches[0]["id"]); roles.append({"id":matches[0]["id"],"value":name})
        result.append({"appId":app,"servicePrincipalId":sp["id"],"roles":roles})
    return result
def main():
    p=argparse.ArgumentParser(description=__doc__); p.add_argument("--config",required=True); p.add_argument("--output",required=True); p.add_argument("--snapshots"); p.add_argument("--read-directory",action="store_true")
    a=p.parse_args(); c=json.loads(pathlib.Path(a.config).read_text())
    if bool(a.snapshots)==a.read_directory: raise ValueError("Choose --snapshots or explicit --read-directory")
    if a.snapshots:
        snapshots=json.loads(pathlib.Path(a.snapshots).read_text()); fetch=lambda app:snapshots[app]
    else:
        az=shutil.which("az")
        account=json.loads(subprocess.check_output([az,"account","show","-o","json"],text=True))
        if account["tenantId"].lower()!=str(uuid.UUID(c["identityTenantId"])): raise ValueError("Active Azure tenant mismatch")
        bearer=json.loads(subprocess.check_output([az,"account","get-access-token","--resource","https://graph.microsoft.com","-o","json"],text=True))["accessToken"]
        def fetch(app):
            query=urllib.parse.urlencode({"$filter":f"appId eq '{app}'","$select":"id,appId,appRoles"})
            req=urllib.request.Request("https://graph.microsoft.com/v1.0/servicePrincipals?"+query,headers={"Authorization":"Bearer "+bearer})
            with urllib.request.urlopen(req,timeout=30) as response: doc=json.load(response)
            if len(doc.get("value",[]))!=1: raise ValueError("Resource service principal must already exist for licensed API "+app)
            return doc["value"][0]
    result={"tenantId":c["identityTenantId"],"profiles":c["collectionProfiles"],"collectionApis":resolve(c["collectionProfiles"],fetch),"offlineFixture":bool(a.snapshots)}
    pathlib.Path(a.output).parent.mkdir(parents=True,exist_ok=True)
    pathlib.Path(a.output).write_text(json.dumps(result,indent=2),encoding="utf-8")
    print("Resolved exact application role IDs. No consent granted.")
if __name__=="__main__": main()

