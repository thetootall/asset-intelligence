"""Ask for the naming decisions and write a recipient config. Local only: no Azure or Entra calls."""
import argparse, json, pathlib, re
ROOT=pathlib.Path(__file__).resolve().parents[1]
EXAMPLE=ROOT/"config/example.json"
DEFAULT_APPLICATION_NAME="Collector"
VAULT=r"(?!.*--)[a-z][a-z0-9-]{1,22}[a-z0-9]"
# key: (question, pattern, rule shown on a bad answer)
DECISIONS={
    "rootDisplayName":("Organization name shown in the application",r"\S(?:.{0,78}\S)?","1-80 characters"),
    "applicationName":("Application name shown on Entra apps, groups and consent",r"[A-Za-z0-9](?:[A-Za-z0-9 ._&-]{0,38}[A-Za-z0-9])?","1-40 letters, digits, spaces or . _ & -"),
    "prefix":("Short prefix for Azure resources and Entra identifiers",r"(?!.*--)[a-z][a-z0-9-]{1,10}[a-z0-9]","3-12 lowercase letters, digits or single hyphens, starting with a letter"),
    "location":("Azure region",r"[a-z][a-z0-9]{2,39}","a region name such as centralus"),
    "resourceGroup":("Dedicated resource group",r"[A-Za-z0-9_().-]{0,89}[A-Za-z0-9_()-]","1-90 letters, digits or _ ( ) . -, not ending in a period"),
    "hostname":("Public hostname, under a domain verified in Entra",r"(?=.{4,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]*[a-z0-9]","a lowercase DNS name such as assets.your-domain.com"),
}
# Optional overrides: (label, pattern, rule, default built from the prefix)
RESOURCES={
    "virtualNetwork":("Virtual network",r"[A-Za-z0-9][A-Za-z0-9_.-]{0,62}[A-Za-z0-9_]","2-64 letters, digits or _ . -","{p}-vnet"),
    "publicIp":("Public IP",r"[A-Za-z0-9](?:[A-Za-z0-9_.-]{0,78}[A-Za-z0-9_])?","1-80 letters, digits or _ . -","{p}-web-ip"),
    "aksCluster":("AKS cluster",r"[A-Za-z0-9](?:[A-Za-z0-9_-]{0,61}[A-Za-z0-9])?","1-63 letters, digits or _ -","{p}-aks"),
    "containerRegistry":("Container registry (globally unique)",r"[a-z0-9]{5,50}","5-50 lowercase letters or digits","cr{c}<unique>"),
    "databaseServer":("PostgreSQL server (globally unique)",r"[a-z0-9][a-z0-9-]{1,61}[a-z0-9]","3-63 lowercase letters, digits or hyphens","{p}-pg-<unique>"),
    "runtimeVault":("Runtime Key Vault (globally unique)",VAULT,"3-24 lowercase letters, digits or single hyphens, starting with a letter","{p}-run-<unique>"),
    "bootstrapVault":("Bootstrap Key Vault (globally unique)",VAULT,"3-24 lowercase letters, digits or single hyphens, starting with a letter","{p}-boot-<unique>"),
}
NAMING_KEYS=[*DECISIONS,"resourceNames"]
def valid(pattern,value): return isinstance(value,str) and value.isprintable() and re.fullmatch(pattern,value) is not None
def validate_names(c):
    for key,(_,pattern,rule) in DECISIONS.items():
        value=c.get(key,DEFAULT_APPLICATION_NAME if key=="applicationName" else None)
        if not valid(pattern,value): raise ValueError(f"Invalid {key}: use {rule}")
    overrides=c.get("resourceNames",{})
    if not isinstance(overrides,dict) or set(overrides)-set(RESOURCES): raise ValueError("resourceNames accepts only: "+", ".join(RESOURCES))
    for key,value in overrides.items():
        if not valid(RESOURCES[key][1],value): raise ValueError(f"Invalid resourceNames.{key}: use {RESOURCES[key][2]}")
    if "runtimeVault" in overrides and overrides["runtimeVault"]==overrides.get("bootstrapVault"): raise ValueError("The two Key Vaults need different names")
def require_chosen_names(c):
    """Stop a real deployment from inheriting the sample's names."""
    example=json.loads(EXAMPLE.read_text(encoding="utf-8"))
    unchanged=[k for k in ("rootDisplayName","prefix","resourceGroup","hostname") if c[k]==example[k]]
    if unchanged: raise ValueError("Choose your own "+", ".join(unchanged)+". Run Invoke-Deployment.ps1 -Stage Configure.")
def default_name(key,prefix): return RESOURCES[key][3].format(p=prefix,c=prefix.replace("-",""))
def plan(c):
    prefix,app=c["prefix"],c.get("applicationName",DEFAULT_APPLICATION_NAME)
    rows=[("Organization",c["rootDisplayName"]),("Web address","https://"+c["hostname"]),("Region",c["location"]),("Resource group",c["resourceGroup"])]
    rows+=[(RESOURCES[k][0].split(" (")[0],c.get("resourceNames",{}).get(k) or default_name(k,prefix)) for k in RESOURCES]
    rows.append(("Managed identities",", ".join(prefix+s for s in ("-aks-control","-aks-kubelet","-runtime-secrets","-bootstrap-secrets"))))
    rows.append(("Entra apps",", ".join(f"{prefix} {app} {s}" for s in ("browser","worker","browser directory","MCP"))))
    rows.append(("Entra groups",", ".join(f"{prefix} {app} {s}" for s in ("admin","editor","viewer"))))
    return "\n".join(f"  {label:<22}{value}" for label,value in rows)
def ask(question,pattern,rule,default=None,automatic=None):
    hint=default or automatic
    while True:
        answer=input(f"{question}{f' [{hint}]' if hint else ''}: ").strip()
        if not answer:
            if default: return default
            if automatic: return None
        elif valid(pattern,answer): return answer
        print(f"  Use {rule}.")
def confirm(question): return input(question+" [y/N]: ").strip().lower() in ("y","yes")
def deployed(c,example): return c["runtime"]!=example["runtime"] or c["identities"]!=example["identities"]
def collect(c,example):
    print("Press Enter to accept a value in [brackets].\n")
    new=json.loads(json.dumps(c))
    old_prefix=c["prefix"]
    for key,(question,pattern,rule) in DECISIONS.items():
        current=c.get(key)
        default=current if current!=example.get(key) or key=="location" else None
        if key=="applicationName": default=current or DEFAULT_APPLICATION_NAME
        if key=="resourceGroup" and (default is None or default=="rg-"+old_prefix): default="rg-"+new["prefix"]
        while True:
            new[key]=ask(question,pattern,rule,default)
            if key in ("rootDisplayName","prefix","resourceGroup","hostname") and new[key]==example[key]: print("  That is the sample value. Choose your own.")
            else: break
    overrides=dict(c.get("resourceNames",{}))
    print("\nAzure resource names\n"+plan(dict(new,resourceNames=overrides)))
    print("\n<unique> is a short suffix Azure generates from the resource group.")
    if confirm("Change individual Azure resource names, for example to match a naming standard?"):
        print("Enter 'auto' to return to the generated name.")
        for key,(label,pattern,rule,_) in RESOURCES.items():
            while True:
                value=ask(label,pattern,rule,overrides.get(key),default_name(key,new["prefix"]))
                if value in (None,"auto"): overrides.pop(key,None)
                else: overrides[key]=value
                if key=="bootstrapVault" and value and value==overrides.get("runtimeVault"): print("  The two Key Vaults need different names."); overrides.pop(key); continue
                break
    new["resourceNames"]=overrides
    validate_names(new); require_chosen_names(new)
    return new
def remaining(c,example):
    keys=["identityTenantId","subscriptionId","kubernetesVersion","operatorCidrs","aksAdminGroupObjectIds","ownerObjectIds","administratorObjectIds"]
    return [k for k in keys if c[k]==example[k]]
def main():
    p=argparse.ArgumentParser(description=__doc__); p.add_argument("--config",default=str(ROOT/"config/recipient.local.json")); p.add_argument("--show",action="store_true",help="Print the names in an existing config and exit")
    a=p.parse_args(); path=pathlib.Path(a.config)
    example=json.loads(EXAMPLE.read_text(encoding="utf-8"))
    if path.resolve()==EXAMPLE.resolve() and not a.show: p.error("Write to a recipient config, not the example.")
    if not path.exists() and a.show: p.error("Config not found: "+str(path))
    current=json.loads(path.read_text(encoding="utf-8-sig")) if path.exists() else example
    if a.show: validate_names(current); print(plan(current)); return
    if deployed(current,example): p.exit(1,"This config already holds deployment outputs. Renaming would create new resources, not rename existing ones. Start a new config for a separate installation.\n")
    try: new=collect(current,example)
    except (EOFError,KeyboardInterrupt): p.exit(1,"\nStopped. Nothing written.\n")
    print("\nFinal names\n"+plan(new)+"\n")
    try: accepted=confirm(f"Save to {path}?")
    except (EOFError,KeyboardInterrupt): accepted=False
    if not accepted: p.exit(1,"Nothing written.\n")
    path.parent.mkdir(parents=True,exist_ok=True)
    path.write_text(json.dumps(new,indent=2,ensure_ascii=False)+"\n",encoding="utf-8")
    print("Saved. Nothing deployed.")
    left=remaining(new,example)
    if left: print("Still to fill in before the Azure stage: "+", ".join(left))
if __name__=="__main__": main()
