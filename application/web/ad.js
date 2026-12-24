"use strict";
(() => {
  const $ = id => document.getElementById(id);
  const state = {data:null, records:[], containers:[], treeLoaded:new Set(), treeMore:new Map(), epoch:0, controller:null, byDN:new Map(), selected:null, expanded:new Set(), page:0, detail:null, request:0, sort:{key:"name",direction:"asc"}};
  const norm = value => String(value || "").trim().toLowerCase();
  const display = value => value === null || value === undefined || value === "" ? "Unknown" : typeof value === "boolean" ? (value ? "Yes" : "No") : String(value);
  const labels = {matched:"Matched by ID / SID / anchor",upn_match:"UPN match only",unmatched:"No match in collected data",ambiguous:"Ambiguous",conflict:"Conflicting attributes",not_loaded:"Entra source unavailable",not_applicable:"—"};
  const el = (tag, text, className) => { const node=document.createElement(tag); if(text!==undefined)node.textContent=text; if(className)node.className=className; return node; };
  const note = (id,text,error=false) => { $(id).textContent=text; $(id).hidden=!text; $(id).classList.toggle("error-notice",error); };
  function sortValue(row,key) {
    if(key==="upn")return row.upn||row.sam_account_name||"";
    if(key==="match")return labels[row.cloud_match?.status]||row.cloud_match?.status||"";
    if(key==="stage")return row.transition?.stage||"";
    return row[key]??"";
  }
  async function api(path, options={}) {
    const response=await fetch(path,{...options,headers:{"Content-Type":"application/json","X-Requested-With":"software-asset-manager",...options.headers}});
    const data=await response.json().catch(()=>({error:"The server response could not be read."}));
    if(!response.ok)throw new Error(data.error || data.message || "Request failed ("+response.status+").");
    return data;
  }
  function list(parent,items) { const ul=el("ul"); for(const item of items)ul.append(el("li",display(item))); parent.append(ul); }
  function properties(parent, entries) {
    const dl=el("dl");
    for(const [name,value] of entries) { const row=el("div",undefined,"ad-property-row"),dd=el("dd"); row.append(el("dt",name));
      if(Array.isArray(value)){if(value.length)list(dd,value);else dd.textContent="None reported";}else dd.textContent=display(value);
      row.append(dd);dl.append(row);
    }parent.append(dl);
  }
  function pageQuery() {
    const table=window.SamTable?.query('classic-ad')||{};
    return new URLSearchParams({q:$("search").value,kind:$("kind").value,service:$("service").value,matched:$("match").value,stage:$("stage").value,dn:state.selected?.dn||"",subtree:String($("subtree").checked),sort:state.sort.key,direction:state.sort.direction,filters:JSON.stringify(table.filters||[]),offset:String(state.page*75),limit:'75'});
  }
  let filterTimer;
  function reloadRows(delay=0) {clearTimeout(filterTimer);state.epoch++;state.controller?.abort();filterTimer=setTimeout(()=>load(false),delay);}
  async function loadContainers(parent='',append=false) {
    const key=norm(parent),offset=append?(state.treeMore.get(key)||0):0;
    const data=await api('/api/ad/containers?'+new URLSearchParams({parent,offset:String(offset)}));
    if(!append)state.containers=state.containers.filter(r=>norm(r.parent_dn)!==key);
    const byId=new Map(state.containers.map(r=>[r.id,r]));for(const r of data.records)byId.set(r.id,r);state.containers=[...byId.values()];
    state.treeLoaded.add(key);data.has_more?state.treeMore.set(key,offset+data.records.length):state.treeMore.delete(key);
    for(const row of state.containers)state.byDN.set(norm(row.dn),row);renderTree();
  }
  async function toggleContainer(row,expanded) {
    try{if(expanded)state.expanded.delete(row.id);else{if(!state.treeLoaded.has(norm(row.dn)))await loadContainers(row.dn);state.expanded.add(row.id);}renderTree(row.id);}catch(error){note('error',error.message,true);}
  }
  function renderRows() {
    let rows=state.records;
    for(const button of document.querySelectorAll("[data-sort]")){
      const active=button.dataset.sort===state.sort.key,th=button.closest("th");
      th.setAttribute("aria-sort",active?(state.sort.direction==="asc"?"ascending":"descending"):"none");
      button.querySelector("span").textContent=active?(state.sort.direction==="asc"?"↑":"↓"):"↕";
    }
    rows=window.SamTable?.configure('classic-ad',[['name','Name / properties'],['kind','Type'],['upn','UPN / account'],['enabled','Enabled'],['match','Entra match'],['stage','Observed transition']].map(([key,label])=>({key,label,get:r=>sortValue(r,key),type:key==='enabled'?'boolean':'text'})),rows,()=>{state.page=0;reloadRows();},true)||rows;
    $("rows").replaceChildren();
    for(const row of rows) {
      const tr=el("tr"),name=el("td"),button=el("button",row.name,"ad-object-link");button.type="button";button.onclick=()=>openProperties(row.id);
      name.append(button,el("span",row.service_account?.status==="confirmed"?"Managed service account":row.service_account?.status==="candidate"?"Service account candidate":row.inferred?"Inferred from object DNs":"","ad-subtext"));tr.append(name);
      tr.append(el("td",row.kind),el("td",row.upn||row.sam_account_name||"—"),el("td",display(row.enabled)));
      const matchCell=el("td"),badge=el("span",labels[row.cloud_match.status]||row.cloud_match.status,"ad-state");
      if(["ambiguous","conflict","not_loaded","upn_match"].includes(row.cloud_match.status))badge.classList.add("attention");matchCell.append(badge);tr.append(matchCell,el("td",row.transition?.stage||"—"));$("rows").append(tr);
    }
    if(!rows.length){const td=el("td","No objects match this location and these filters.");td.colSpan=6;const tr=el("tr");tr.append(td);$("rows").append(tr);}
    $("result-count").textContent=(state.data?.total||0).toLocaleString()+" objects · Page "+(state.page+1)+" of "+Math.max(1,Math.ceil((state.data?.total||0)/75));
    $("previous").disabled=state.page===0;$("next").disabled=(state.page+1)*75>=(state.data?.total||0);
    window.SamTable?.attach($("rows").closest("table"),"classic-ad");
    $("location").textContent=state.selected?.dn||"All directory objects";$("container-properties").hidden=!state.selected;
  }
  function selectContainer(row) {state.selected=row;state.page=0;renderTree();reloadRows();}
  function renderTree(focusId) {
    const host=$("tree");host.replaceChildren();
    const containers=state.containers;
    const children=new Map();
    for(const row of containers){const parent=norm(row.parent_dn);if(!children.has(parent))children.set(parent,[]);children.get(parent).push(row);}
    for(const rows of children.values())rows.sort((a,b)=>a.name.localeCompare(b.name));
    function branch(parent,level) {
      const group=el("div");if(level>1)group.setAttribute("role","group");
      for(const row of children.get(parent)||[]) {
        const wrapper=el("div");wrapper.setAttribute("role","none");
        const node=el("div",undefined,"ad-tree-node");node.setAttribute("role","treeitem");node.setAttribute("aria-level",level);node.setAttribute("aria-selected",String(state.selected?.id===row.id));node.tabIndex=-1;node.dataset.id=row.id;
        const has=row.has_children||children.has(norm(row.dn)),expanded=state.expanded.has(row.id);
        if(has)node.setAttribute("aria-expanded",String(expanded));
        const expander=el("span",has?(expanded?"▾":"▸"):"·","ad-expander");expander.setAttribute("aria-hidden","true");
        expander.onclick=event=>{event.stopPropagation();if(has){toggleContainer(row,expanded);}};
        node.append(expander,el("span",row.kind==="ou"?"▣":"▤","ad-folder"),el("span",row.name));
        node.title=row.dn+(row.inferred?" (inferred container)":"");node.onclick=()=>{selectContainer(row);renderTree(row.id);};
        node.ondblclick=()=>{if(has){toggleContainer(row,expanded);}};
        node.onkeydown=event=>{
          const visible=[...host.querySelectorAll("[role=treeitem]")],i=visible.indexOf(node);
          let target;
          if(event.key==="ArrowDown")target=visible[i+1];
          else if(event.key==="ArrowUp")target=visible[i-1];
          else if(event.key==="Home")target=visible[0];
          else if(event.key==="End")target=visible.at(-1);
          else if(event.key==="ArrowRight"){if(has&&!expanded){toggleContainer(row,false);}else if(has)target=visible[i+1];}
          else if(event.key==="ArrowLeft"){if(has&&expanded){toggleContainer(row,true);}else target=visible.find(n=>n.dataset.id===state.byDN.get(norm(row.parent_dn))?.id);}
          else if(event.key==="Enter"||event.key===" "){selectContainer(row);renderTree(row.id);}
          else return;
          event.preventDefault();if(target){visible.forEach(n=>n.tabIndex=-1);target.tabIndex=0;target.focus();}
        };
        wrapper.append(node);if(has&&expanded)wrapper.append(branch(norm(row.dn),level+1));group.append(wrapper);
      }
      if(state.treeMore.has(parent)){const more=el('button','Load more containers','ad-object-link');more.onclick=()=>loadContainers(parent,true).catch(e=>note('error',e.message,true));group.append(more);}return group;
    }
    host.append(branch("",1));
    const nodes=[...host.querySelectorAll("[role=treeitem]")],active=nodes.find(n=>n.dataset.id===(focusId||state.selected?.id))||nodes[0];
    if(active){active.tabIndex=0;if(focusId)active.focus();}
  }
  function switchTab(name,focus=false) {
    for(const button of document.querySelectorAll("[data-tab]")){const on=button.dataset.tab===name;button.setAttribute("aria-selected",on);button.tabIndex=on?0:-1;$("panel-"+button.dataset.tab).hidden=!on;if(on&&focus)button.focus();}
  }
  function renderAttributes() {
    const host=$("attributes");host.replaceChildren();if(!state.detail)return;
    const row=state.detail.record,q=norm($("attribute-search").value);
    const hidePropertyNames=$("hide-property-names").checked;
    const entries=Object.entries(row.attributes).filter(([key,value])=>(!hidePropertyNames||key.toLowerCase()!=="propertynames")&&(norm(key).includes(q)||norm(Array.isArray(value)?value.join(";"):value).includes(q))).sort(([a],[b])=>a.localeCompare(b));
    properties(host,entries.map(([key,value])=>[key,row.multi_value_attributes[key]||value]));
    if(!entries.length)host.append(el("p","No matching attributes."));
    if(row.redacted_attributes?.length)host.append(el("p","Secret attributes omitted: "+row.redacted_attributes.join(", "),"small-label"));
  }
  function getAttribute(record,...names) {
    const attributes=record.attributes||{},multi=record.multi_value_attributes||{};
    for(const name of names){const key=Object.keys(attributes).find(k=>k.toLowerCase()===name.toLowerCase());if(key)return multi[key]??attributes[key];}
    return undefined;
  }
  function check(label,value,mode,detail) {
    return {label,status:mode,value:display(value),detail};
  }
  function renderSecurity(record,memberships) {
    const host=$("panel-security");host.replaceChildren();
    host.append(el("p","Read-only indicators from the collected attributes and direct group membership. Review these signals; they are not a vulnerability scan or an effective-access calculation.","small-label"));
    const checks=[];
    const enabled=record.enabled;
    checks.push(check("Account state",enabled,enabled===false?"review":enabled===true?"info":"unknown",enabled===false?"Disabled in the snapshot; confirm interactive and workload access is also revoked.":"Enabled state observed from the selected AD report."));
    for(const [label,attribute,warning,detail] of [
      ["Password not required","PasswordNotRequired","High","Account permits sign-in without a password requirement."],
      ["Password never expires","PasswordNeverExpires","Review","Confirm this exception has an owner, compensating controls, and a rotation plan."],
      ["Kerberos pre-authentication disabled","DoesNotRequirePreAuth","High","This setting can expose the account to offline password-guessing attacks."],
      ["Unconstrained delegation","TrustedForDelegation","High","Confirm the delegation requirement and restrict the trusted host scope."],
      ["Protocol transition delegation","TrustedToAuthForDelegation","High","Review the account's protocol transition delegation exposure."],
    ]) {
      const value=getAttribute(record,attribute);
      const status=value===undefined||value===null?"unknown":value===true||String(value).toLowerCase()==="true"?warning:"pass";
      checks.push(check(label,value,status,detail));
    }
    const allowed=getAttribute(record,"msDS-AllowedToDelegateTo");
    checks.push(check("Constrained delegation targets",allowed,allowed===undefined||allowed===null?"unknown":(Array.isArray(allowed)?allowed.length>0:String(allowed).trim()!=="")?"review":"pass","Review each listed service principal and confirm the delegation is still required."));
    const adminCount=getAttribute(record,"adminCount");
    checks.push(check("Protected-account marker (adminCount)",adminCount,adminCount===undefined||adminCount===null?"unknown":String(adminCount)==="1"?"review":"info","adminCount is a historical/protection indicator; validate current privileged-group membership separately."));
    const sidHistory=getAttribute(record,"SIDHistory");
    checks.push(check("SID history",sidHistory,sidHistory===undefined||sidHistory===null?"unknown":(Array.isArray(sidHistory)?sidHistory.length>0:String(sidHistory).trim()!=="")?"review":"pass","Confirm each historical SID is necessary and trusted."));
    const spns=getAttribute(record,"ServicePrincipalNames","ServicePrincipalName");
    if(record.kind==="user")checks.push(check("Service principal names",spns,spns===undefined||spns===null?"unknown":(Array.isArray(spns)?spns.length>0:String(spns).trim()!=="")?"review":"pass","SPNs on user accounts need a service owner, purpose, and credential rotation plan."));
    const privileged=(memberships||[]).filter(g=>/(domain admins|enterprise admins|schema admins|administrators|account operators|backup operators|server operators|dnsadmins|group policy creator owners|key admins)/i.test(g.name||""));
    if(record.kind==="user")checks.push(check("Potentially privileged group membership",privileged.length?privileged.map(g=>g.name):[],privileged.length?"review":"info",privileged.length?"Name-based indicators only; verify the actual group SID and effective nested membership.":"No collected direct or primary membership matched the built-in privileged-group name patterns."));
    const hostDescriptor=getAttribute(record,"nTSecurityDescriptor");
    checks.push(check("Object security descriptor",hostDescriptor===undefined||hostDescriptor===null?"Unknown":"Present",hostDescriptor===undefined||hostDescriptor===null?"unknown":"info","The SDDL is retained under Attributes; this view does not resolve ACE trustees or calculate effective rights."));
    const listNode=el("div",undefined,"ad-security-checks");
    for(const item of checks){const card=el("article",undefined,"ad-security-check"),head=el("div",undefined,"ad-security-heading"),badge=el("span",item.status==="pass"?"No signal":item.status==="review"?"Review":item.status==="High"?"High":item.status==="info"?"Observed":"Unknown","ad-security-status");badge.dataset.state=item.status;head.append(el("h3",item.label),badge);card.append(head,el("p","Observed value: "+item.value),el("p",item.detail,"small-label"));listNode.append(card);}
    host.append(listNode);
  }
  function memberList(host,title,id,relation) {
    const section=el('section'),heading=el('h3',title),search=el('input'),list=el('ul',undefined,'ad-member-list'),status=el('span'),previous=el('button','Previous'),next=el('button','Next');
    search.type='search';search.placeholder='Search members';search.setAttribute('aria-label',title+' search');previous.type=next.type='button';section.append(heading,search,list,previous,status,next);host.append(section);
    let offset=0,epoch=0,timer,controller;const request=state.request;
    async function loadMembers(){const current=++epoch;controller?.abort();controller=new AbortController();try{const data=await api('/api/ad/members?'+new URLSearchParams({id,relation,q:search.value,offset:String(offset),limit:'50'}),{signal:controller.signal});if(current!==epoch||request!==state.request)return;list.replaceChildren();for(const row of data.records){const li=el('li'),button=el('button',row.name||row.dn,'ad-object-link');button.onclick=()=>openProperties(row.id,row.dn);li.append(button);list.append(li);}if(!data.records.length)list.append(el('li','None'));status.textContent=` ${data.total.toLocaleString()} · Page ${Math.floor(offset/50)+1} `;previous.disabled=offset===0;next.disabled=offset+50>=data.total;}catch(error){if(error.name!=='AbortError'&&current===epoch)status.textContent=error.message;}}
    previous.onclick=()=>{offset=Math.max(0,offset-50);loadMembers();};next.onclick=()=>{offset+=50;loadMembers();};search.oninput=()=>{offset=0;epoch++;controller?.abort();clearTimeout(timer);timer=setTimeout(loadMembers,200);};loadMembers();
  }
  async function openProperties(id,dn) {
    const request=++state.request;state.detail=null;
    for(const key of ["general","memberships","security","cloud"])$("panel-"+key).replaceChildren();
    $("attributes").replaceChildren();$("attribute-search").value="";$("property-title").textContent="Properties";$("property-status").textContent="Loading object…";
    switchTab("general");if(!$("properties").open)$("properties").showModal();
    try {
      const data=await api("/api/ad/object?"+new URLSearchParams(id?{id}:{dn}));if(request!==state.request)return;state.detail=data;
      const row=data.record; $("property-title").textContent=row.name;$("property-status").textContent="";
      const general=$("panel-general");
      properties(general,[["Object type",row.kind],["Distinguished name",row.dn],["Parent",row.parent_dn],["Object GUID (AD)",row.object_guid],["SID",row.sid],["UPN",row.upn],["Account name",row.sam_account_name],["Enabled",row.enabled],["Observed at",row.observed_at],["Source report",row.provenance.file],["Source row",row.provenance.row],["Service account classification",row.service_account?.status],["Classification evidence",row.service_account?.reasons||[]],["Inferred container",row.inferred]]);
      renderAttributes();
      const membership=$("panel-memberships");membership.append(el("p","Direct and primary-group membership are listed separately. Nested membership is not expanded.","small-label"));
      if(row.kind==="group"){memberList(membership,"Direct members",row.id,"direct");memberList(membership,"Primary group members",row.id,"primary");}
      memberList(membership,"MemberOf attribute",row.id,"member_of");
      memberList(membership,"Direct membership found in collected groups",row.id,"parent_direct");
      memberList(membership,"Primary membership found in collected groups",row.id,"parent_primary");
      renderSecurity(row,data.memberships);if(data.memberships_has_more)$("panel-security").append(el("p","More group memberships are available on the Memberships tab; security indicators shown here cover the first 200.","notice"));
      const cloud=$("panel-cloud"),match=row.cloud_match,t=row.transition;
      properties(cloud,[["Match result",labels[match.status]],["Matching evidence",match.basis],["Entra object ID",match.entra_object_id],["Candidate IDs",match.candidate_ids],["Cloud display name",match.cloud?.display_name],["Cloud UPN",match.cloud?.upn],["On-premises sync enabled",match.cloud?.on_premises_sync_enabled],["Last directory sync",match.cloud?.last_sync_at]]);
      if(t)properties(cloud,[["Observed stage",t.stage],["Identity authority (derived)",t.identity_authority]]);
      cloud.append(el("h3","Collected identity and SOA data"));
      const evidenceTable=el("table",undefined,"ad-evidence-table"),head=el("thead"),header=el("tr");
      for(const title of ["Source / observed at","Attribute","Collected value"])header.append(el("th",title));
      head.append(header);evidenceTable.append(head);const body=el("tbody");
      const addEvidence=(source,observed,attribute,value)=>{const tr=el("tr");tr.append(el("td",source+(observed?" · "+observed:" · observation time unavailable")),el("td",attribute),el("td",value===null||value===undefined||value===""?"Not returned in this source":display(value)));body.append(tr);};
      addEvidence("On-premises AD",row.observed_at,"objectGUID",row.object_guid);
      addEvidence("On-premises AD",row.observed_at,"objectSid",row.sid);
      addEvidence("On-premises AD",row.observed_at,"userPrincipalName",row.upn);
      addEvidence("On-premises AD",row.observed_at,"sourceAnchor",row.source_anchor);
      const entraSnapshot=(data.cloud_sources||[]).find(source=>source.id===(row.kind==='group'?'groups':'users'));
      const entraLabel=row.kind==='group'?'Microsoft Entra groups':'Microsoft Entra users';
      if(match.cloud){
        const entraAt=entraSnapshot?.observed_at;
        addEvidence(entraLabel,entraAt,"id",match.cloud.id);
        addEvidence(entraLabel,entraAt,"userPrincipalName",match.cloud.upn);
        addEvidence(entraLabel,entraAt,"onPremisesSyncEnabled",match.cloud.on_premises_sync_enabled);
        addEvidence(entraLabel,entraAt,"onPremisesLastSyncDateTime",match.cloud.last_sync_at);
      }else addEvidence(entraLabel,entraSnapshot?.observed_at,"Identity match",labels[match.status]||match.status);
      for(const [key,label] of [['identity','Entra identity authority'],['exchange','Exchange attribute authority']]) {
        const observation=row.authority_observations?.[key];
        if(!observation)continue;
        addEvidence(observation.source||label,observation.observed_at,label,observation.value);
        addEvidence(label,observation.observed_at,'Evidence status',observation.status);
        addEvidence(label,observation.last_attempt_at,'Latest collection attempt',observation.latest_collection_status);
        if(observation.change_observed_at)addEvidence(label,observation.change_observed_at,'Observed value change',`${observation.previous_value} → ${observation.value}`);
        if(key==='exchange')addEvidence(label,observation.observed_at,'Mailbox in cloud',observation.mailbox_in_cloud);
      }
      if(t?.observed_at){
        for(const [name,value] of [["writeback_configured",t.writeback_configured],["writeback_verified",t.writeback_verified]])addEvidence("Supplemental CloudEvidence",t.observed_at,name,value);
        addEvidence("Supplemental CloudEvidence",t.observed_at,"evidence_ref",t.evidence_ref);
      }else addEvidence("Supplemental CloudEvidence",null,"Writeback observations","No matching supplemental record in this import");
      evidenceTable.append(body);cloud.append(evidenceTable);
      cloud.append(el("p","Authority observations have independent dates and collection status. A cloud-managed value is a current observed state; a recorded before/after value establishes an observed change. The change may have happened between checks. Mailbox placement and writeback remain separate facts.","small-label"));
      if(match.status==="upn_match")cloud.append(el("p","UPN-only correlation needs review before migration decisions; UPNs can be renamed or reused.","notice demo-notice"));
      if(match.entra_object_id){const url=window.EntraLinks?.href(row.kind,match.entra_object_id,data.snapshot.tenant_id);if(url){const link=el("a","Open matched object in Entra","button button-quiet");link.href=url;link.target="_blank";link.rel="noopener noreferrer";cloud.append(link);}if(state.data.permissions.includes("evidence.read")){const relationships=el("a","Explore collected apps, groups & activity","button button-quiet");relationships.href="/objects?"+new URLSearchParams({type:row.kind,id:match.entra_object_id,tenant:data.snapshot.tenant_id});relationships.target="_blank";relationships.rel="noopener noreferrer";cloud.append(relationships);}}
      cloud.append(el("p","An AD object GUID is not an Entra object ID. No match is limited to collected Entra scope; it does not prove an object is on-premises only. Unknown cloud states require additional evidence.","small-label"));
      properties(cloud,data.cloud_sources.map(s=>[s.id+" source",s.observed_at+" · "+display(s.collection_status)]));
    }catch(error){if(request===state.request)$("property-status").textContent=error.message;}
  }
  async function load(refreshTree=true) {
    const epoch=++state.epoch;state.controller?.abort();const controller=new AbortController();state.controller=controller;
    $("refresh").disabled=true;note("error","");
    try{
      const data=await api("/api/ad/bootstrap?"+pageQuery(),{signal:controller.signal});if(epoch!==state.epoch)return;
      if(data.total>0 && state.page*75>=data.total){state.page=Math.floor((data.total-1)/75);return load(false);}
      state.data=data;state.records=data.records;for(const row of data.records)state.byDN.set(norm(row.dn),row);
      $("identity").textContent="Signed in: "+data.user.name;
      $("metrics").replaceChildren();
      for(const [label,count,noteText] of [["Users",data.counts.user,"Observed in AD"],["Computers",data.counts.computer,"Observed in AD"],["Groups",data.counts.group,"Observed in AD"],["Service accounts",(data.counts.service_confirmed||0)+(data.counts.service_candidate||0),(data.counts.service_confirmed||0)+" managed · "+(data.counts.service_candidate||0)+" candidates"]]){
        const card=el("div",undefined,"metric");card.append(el("div",label,"metric-label"),el("div",(count||0).toLocaleString(),"metric-value"),el("p",noteText,"metric-note"));$("metrics").append(card);
      }
      $("browser").hidden=!data.snapshot;$("empty").hidden=!!data.snapshot;$("coverage").replaceChildren();
      $("source-summary").textContent=data.snapshot?data.snapshot.scope.domain_dn+" · Collected "+data.snapshot.source_completed_at+" · "+data.snapshot.CollectionStatus:"No imported AD snapshot.";
      if(data.snapshot){const host=$("coverage");host.replaceChildren();properties(host,[["Tenant",data.snapshot.tenant_id],["Imported at",data.snapshot.imported_at],["Fingerprint",data.snapshot.sha256],["Service account coverage",data.snapshot.quality?.service_account_coverage]]);
        for(const [kind,report] of Object.entries(data.snapshot.provenance?.reports||{}))properties(host,[[kind+" report",report.file+" · "+report.rows+" objects · "+report.observed_at]]);
        properties(host,data.cloud_sources.map(s=>["Entra "+s.id,s.observed_at+" · "+display(s.collection_status)]));
        list(host,data.snapshot.quality?.warnings||[]);list(host,(data.snapshot.quality?.collection_issues||[]).map(i=>i.message));
      }
      const selectedStage=$("stage").value;$("stage").replaceChildren(new Option("All observed stages",""));for(const [stage,count] of Object.entries(data.stages))$("stage").add(new Option(stage+" ("+count+")",stage));$("stage").value=selectedStage;
      if(refreshTree){state.containers=[];state.treeLoaded.clear();state.treeMore.clear();await loadContainers();if(epoch!==state.epoch)return;for(const row of state.containers.filter(r=>!r.parent_dn)){state.expanded.add(row.id);await loadContainers(row.dn);}}
      const linked=new URLSearchParams(location.search);
      if(linked.has("entra")&&!state.deepLinkHandled){
        state.deepLinkHandled=true;
        if(norm(linked.get("tenant"))===norm(data.snapshot?.tenant_id)){$("search").value=linked.get("entra");reloadRows();}
        else note("error","This link belongs to a different tenant than the AD snapshot.",true);
      }
      renderTree();renderRows();
      $("seed-panel").hidden=!data.permissions.includes("ad.ingest")||data.read_only;
      $("ad-source-setup-link").hidden=!data.permissions.includes("collection.read");
      $("seed-form").hidden=data.permissions.includes("collection.read")||!!data.snapshot;
      $("export-ad").hidden=!data.snapshot||!data.permissions.includes("ad.export");

    }catch(error){if(error.name!=="AbortError"&&epoch===state.epoch)note("error",error.message,true);}finally{if(epoch===state.epoch)$("refresh").disabled=false;}
  }
  $("filters").onsubmit=e=>e.preventDefault();
  for(const id of ["search","kind","service","match","stage","subtree"])$(id).addEventListener(id==="search"?"input":"change",()=>{state.page=0;reloadRows(id==='search'?200:0);});
  $("reset").onclick=()=>{for(const id of ["search","kind","service","match","stage"])$(id).value="";state.page=0;reloadRows();};
  $("all-objects").onclick=()=>selectContainer(null);
  $("container-properties").onclick=()=>state.selected&&openProperties(state.selected.id);
  $("previous").onclick=()=>{state.page--;reloadRows();};$("next").onclick=()=>{state.page++;reloadRows();};
  $("refresh").onclick=load;$("attribute-search").oninput=renderAttributes;$("hide-property-names").onchange=renderAttributes;
  for(const button of document.querySelectorAll("[data-sort]"))button.onclick=()=>{const key=button.dataset.sort;if(state.sort.key===key)state.sort.direction=state.sort.direction==="asc"?"desc":"asc";else state.sort={key,direction:"asc"};state.page=0;reloadRows();};
  $("close-properties").onclick=()=>$("properties").close();$("properties").addEventListener("close",()=>{state.request++;});
  const tabs=[...document.querySelectorAll("[data-tab]")];for(const [i,button] of tabs.entries()){
    button.onclick=()=>switchTab(button.dataset.tab);button.onkeydown=e=>{let index;if(e.key==="ArrowRight")index=(i+1)%tabs.length;else if(e.key==="ArrowLeft")index=(i+tabs.length-1)%tabs.length;else if(e.key==="Home")index=0;else if(e.key==="End")index=tabs.length-1;else return;e.preventDefault();switchTab(tabs[index].dataset.tab,true);};
  }
  $("seed-form").onsubmit=async event=>{
    event.preventDefault();const file=$("seed-file").files[0];if(!file)return;
    if(file.size>256*1024*1024){note("feedback","The initial snapshot exceeds 256 MiB.",true);return;}
    $("import-ad").disabled=true;
    try{const body=await file.text();JSON.parse(body);const result=await api("/api/ad/import",{method:"POST",body});note("feedback",result.unchanged?"This snapshot is already loaded.":"Initial AD snapshot validated and imported.");await load();}
    catch(error){note("feedback",error.message,true);}finally{$("import-ad").disabled=false;}
  };
  $("export-ad").onclick=()=>{
    const query=pageQuery();
    location.href="/api/ad/export.csv?"+query;
  };
  load();
})();
