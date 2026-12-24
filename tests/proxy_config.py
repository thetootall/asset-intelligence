"""Check the packaged OAuth2 Proxy settings locally, with OIDC discovery disabled only in this test."""
import json,pathlib,subprocess,sys
ROOT=pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/'scripts'))
import render
c=json.loads((ROOT/'config/example.json').read_text())
deploy=next(x for x in render.render(c)['30-runtime'] if x['kind']=='Deployment' and x['metadata']['name']=='collector-oauth')
env={x['name']:x['value'] for x in deploy['spec']['template']['spec']['containers'][0]['env'] if 'value' in x}
env.update(OAUTH2_PROXY_CLIENT_SECRET='local-test-only',OAUTH2_PROXY_COOKIE_SECRET='bG9jYWwtdGVzdC1vbmx5LXNlY3JldC0zMmJ5dGVzISE=',OAUTH2_PROXY_SKIP_OIDC_DISCOVERY='true',OAUTH2_PROXY_LOGIN_URL='https://identity.invalid/authorize',OAUTH2_PROXY_REDEEM_URL='https://identity.invalid/token',OAUTH2_PROXY_OIDC_JWKS_URL='https://identity.invalid/keys')
args=['docker','run','--rm','--network','none','--read-only','--user','10001:10001']
for key,value in env.items(): args+=['-e',key+'='+value]
args+=[c['images']['oauth2Proxy'],'--config-test']
subprocess.run(args,check=True)
