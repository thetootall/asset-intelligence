"""Internal browser authorization adapter. Never trust caller-supplied identity."""
import http.server,json,os,pathlib,threading,time,urllib.request,urllib.parse,urllib.error,uuid
ROLES={"collector.admin","collector.editor","collector.viewer"}
class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self,*args,**kwargs): return None
OPEN=urllib.request.build_opener(NoRedirect)
LOCK=threading.Lock()
TOKEN=["",0]
CACHE={}
def request(url,headers=None,data=None):
    with OPEN.open(urllib.request.Request(url,data=data,headers=headers or {}),timeout=15) as response:
        return response.status,dict(response.headers.items()),response.read(4*1024*1024)
def token():
    with LOCK:
        if TOKEN[1]>time.monotonic()+60: return TOKEN[0]
        tenant=str(uuid.UUID(os.environ["AZURE_TENANT_ID"])); client=str(uuid.UUID(os.environ["AZURE_CLIENT_ID"]))
        body=urllib.parse.urlencode({"client_id":client,"grant_type":"client_credentials","scope":"https://graph.microsoft.com/.default","client_assertion_type":"urn:ietf:params:oauth:client-assertion-type:jwt-bearer","client_assertion":pathlib.Path(os.environ["AZURE_FEDERATED_TOKEN_FILE"]).read_text().strip()}).encode()
        _,_,raw=request("https://login.microsoftonline.com/"+tenant+"/oauth2/v2.0/token",{"Content-Type":"application/x-www-form-urlencoded"},body)
        value=json.loads(raw); TOKEN[:]=[value["access_token"],time.monotonic()+int(value["expires_in"])]
        return TOKEN[0]
def groups(email):
    with LOCK:
        cached=CACHE.get(email)
        if cached and cached[0]>time.monotonic(): return cached[1]
    url="https://graph.microsoft.com/v1.0/users/"+urllib.parse.quote(email,safe="")+"/transitiveMemberOf/microsoft.graph.group?$count=true&$select=id,displayName&$top=999"
    names=set(); seen=set()
    for _ in range(20):
        if url in seen or urllib.parse.urlsplit(url).scheme!="https" or urllib.parse.urlsplit(url).netloc!="graph.microsoft.com": raise ValueError("Invalid directory page")
        seen.add(url)
        _,_,raw=request(url,{"Authorization":"Bearer "+token(),"ConsistencyLevel":"eventual"})
        doc=json.loads(raw)
        if not isinstance(doc.get("value"),list): raise ValueError("Invalid directory response")
        for item in doc["value"]:
            names.add(str(uuid.UUID(item["id"])))
            name=item.get("displayName")
            if isinstance(name,str) and name and name.isascii() and name not in ROLES and not any(x in name for x in ",\r\n"):
                names.add(name)
        url=doc.get("@odata.nextLink")
        if not url: break
    else: raise ValueError("Directory membership exceeds bounded lookup")
    result=sorted(names)
    if len(",".join(result).encode())>48000: raise ValueError("Directory header too large")
    with LOCK:
        if len(CACHE)>=1000: CACHE.clear()
        CACHE[email]=(time.monotonic()+30,result)
    return result
def authorize(cookie):
    # Fixed internal endpoint; no incoming identity or bearer header is forwarded.
    status,headers,_=request("http://collector-oauth:4180/oauth2/auth",{"Cookie":cookie,"X-Forwarded-Proto":"https"})
    h={k.lower():v for k,v in headers.items()}
    if status not in (200,202): raise ValueError("Authentication denied")
    email=h.get("x-auth-request-email","")
    roles=set(x.strip() for x in h.get("x-auth-request-groups","").split(",")) & ROLES
    if not roles or "@" not in email or any(x in email for x in "\r\n,"): raise ValueError("Missing trusted identity")
    return email,sorted(roles|set(groups(email))),h.get("set-cookie")
class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def do_GET(self):
        if self.path=="/healthz": self.send_response(200); self.end_headers(); return
        if self.path!="/auth": self.send_response(404); self.end_headers(); return
        try:
            email,members,cookie=authorize(self.headers.get("Cookie",""))
            self.send_response(202)
            self.send_header("X-Auth-Request-Email",email)
            self.send_header("X-Auth-Request-Groups",",".join(members))
            if cookie: self.send_header("Set-Cookie",cookie)
            self.end_headers()
        except urllib.error.HTTPError as error:
            self.send_response(error.code if error.code in (401,403) else 502); self.end_headers()
        except Exception:
            self.send_response(502); self.end_headers()
if __name__=="__main__": http.server.ThreadingHTTPServer(("0.0.0.0",8081),Handler).serve_forever()

