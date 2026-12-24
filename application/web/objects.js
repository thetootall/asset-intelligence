"use strict";
(() => {
  const $ = selector => document.querySelector(selector);
  const params = new URLSearchParams(location.search), type = params.get("type") || "group", id = params.get("id") || "", tenant = params.get("tenant") || "";
  const selfProfile = type === 'user' && !id && !params.get('lookup');
  const list = value => Array.isArray(value) ? value : [];
  const number = value => value === null || value === undefined || !Number.isFinite(Number(value)) ? "—" : Number(value).toLocaleString();
  const date = value => { if (!value) return "Not recorded"; const parsed = new Date(value); return Number.isNaN(parsed.getTime()) ? "Not recorded" : new Intl.DateTimeFormat(undefined, {year:"numeric", month:"short", day:"numeric", hour:"numeric", minute:"2-digit"}).format(parsed); };
  const state = {data:null, people:[], page:1, pageSize:75, loading:false,queued:false};
  function node(tag, className, text) { const element = document.createElement(tag); if(className) element.className=className; if(text !== undefined && text !== null) element.textContent=String(text); return element; }
  function append(parent,...children) { children.filter(Boolean).forEach(child=>parent.append(child)); return parent; }
  function link(text, href, className="") { if(!href) return node("span",className,text); const element=node("a",className,text); element.href=href; element.target="_blank"; element.rel="noopener noreferrer"; return element; }
  function portal(kind, objectId, tenantId) { return window.EntraLinks?.href(kind,objectId,tenantId) || null; }
  function objectUrl(kind, objectId, tenantId) { return `/objects?${new URLSearchParams({type:kind,id:objectId||"",tenant:tenantId||""})}`; }
  function addBusinessUnit(person,tenantId){return append(node("div","cell-secondary"),window.SamObjects.link({type:"business-unit",id:person.business_unit_code||person.business_unit,tenant:tenantId},person.business_unit_code||person.business_unit));}
  function personKey(person) { return `${person.tenant_id || state.data?.tenant_id || tenant}:${person.id || person.user_id || person.upn || ""}`; }
  function mergePeople(data) {
    if(data.relationship_page)return list(data.people);
    const rows=new Map();
    if(type === "user")rows.set(personKey(data),{...data,assigned:false});
    list(data.users).forEach(person=>rows.set(personKey(person), {...person,assigned:true}));
    list(data.activity?.people || (type === "activity" ? data.people : [])).forEach(person=>{
      const key=personKey(person), prior=rows.get(key) || {};
      rows.set(key,{...prior,...person,id:person.id || person.user_id || prior.id,display_name:person.display_name || prior.display_name,upn:person.upn || prior.upn,department:person.department || prior.department,direct_assignment:prior.direct_assignment ?? person.direct_assignment,group_ids:prior.group_ids || person.group_ids,group_names:prior.group_names || person.group_names,assigned:!!prior.assigned,activity_observed:true});
    });
    return [...rows.values()];
  }
  function activityQuery(){const table=window.SamTable?.query('people')||{},sort=$("#sort").value;
    const q=new URLSearchParams({search:String($("#search").value||"").trim(),department:$("#department-filter").value,evidence:$("#evidence-filter").value,filters:JSON.stringify(table.filters||[]),offset:(state.page-1)*state.pageSize,limit:state.pageSize});
    if(tenant)q.set('tenant',tenant);for(const key of ['app_id','user_id'])if(params.get(key))q.set(key,params.get(key));
    if(state.loaded||table.sort){q.set('sort',table.sort||({signins:'successful',days:'days',recent:'last',name:'name'}[sort]||'name'));q.set('direction',table.sort?table.direction:(sort==='name'?'asc':'desc'));}return q;}
  const relationshipType=['group','package','application'].includes(type);
  function peopleQuery(){const q=activityQuery();q.delete('app_id');q.delete('user_id');q.set('type',type);q.set('id',id);q.set('tenant',tenant);return q;}
  function reloadPeople(){if((type==='activity'||relationshipType)&&state.data?.paged)load(false);else renderPeople();}
  async function load(refreshDetails=true) {
    if(state.loading){state.queued=true;return;}
    const query=type==='activity'?activityQuery().toString():relationshipType?peopleQuery().toString():''; state.loading=true;$("#refresh").disabled=true;$("#object-content").setAttribute("aria-busy","true");
    const controller=new AbortController(), timeout=setTimeout(()=>controller.abort(),45000);
    const progress=window.SamObjects?.loading?.($('#object-loading'),selfProfile?'/api/profile':type==='activity'?'/api/it/activity':'/api/objects',type);
    try {
      async function fetchData(path){progress?.update(path,type);const response=await fetch(path,{credentials:"same-origin",cache:'no-store',signal:controller.signal,headers:{Accept:"application/json"}});progress?.stage('Reading response');if(!response.ok){let message=`Request failed (${response.status}).`;try{message=(await response.json()).error||message;}catch(_){}throw new Error(message);}return response.json();}
      const path=selfProfile?'/api/profile':type==='activity'?'/api/it/activity?'+query:'/api/objects?'+new URLSearchParams({type,id,tenant,lookup:params.get('lookup')||''});
      let data=relationshipType&&!refreshDetails&&state.data?state.data:await fetchData(path);
      if(relationshipType&&data.people_page){const page=await fetchData('/api/objects/people?'+query);data={...data,...page,relationship_page:true};}
      if((type==='activity'&&query!==activityQuery().toString())||(relationshipType&&query!==peopleQuery().toString())){state.queued=true;return;}
      if(data.paged&&state.page>1&&!data.people.length){state.page=Math.max(1,Math.ceil(data.total/state.pageSize));state.queued=true;return;}
      progress?.stage('Rendering record');state.data=data;state.people=mergePeople(data);if(!data.paged)state.page=1;
      const name=type === "activity" ? "User Activity" : data.name || data.application?.name || id;
      $("#object-name").textContent=name;document.title=`${name} · Asset Intelligence`;
      $("#object-type").textContent=selfProfile ? 'MY PROFILE' : type === "activity" ? "COLLECTED ENTRA ACTIVITY" : `${type.toUpperCase()} · CONNECTED PEOPLE`;
      $("#object-id").textContent=type === "activity" ? "" : `Object ID ${data.id || id}${data.tenant_id || tenant ? ` · Tenant ${data.tenant_id || tenant}` : ""}`;
      const descriptions={group:"Explore the people and application relationships recorded for this group.",package:"Explore distinct people in the resources connected to this access package. Resource membership is separate from an entitlement assignment.",application:"Explore direct assignments, group members, and recorded user activity for this application.",user:"Explore this person's collected application and group relationships.",activity:"Explore people observed in application activity, with collection dates and source records."};
      $("#object-description").textContent=descriptions[type] || "Explore connected Entra evidence.";
      const href=selfProfile ? null : portal(type,data.id || id,data.tenant_id || tenant); $("#entra-link").hidden=!href;if(href)$("#entra-link").href=href;
      if(!selfProfile&&["user","group"].includes(type)&&!$("#classic-ad-link")){
        progress?.update('/api/session');
        const session=await fetch("/api/session",{credentials:"same-origin",signal:controller.signal}).then(r=>r.ok?r.json():null);
        progress?.stage('Rendering record');
        if(session?.permissions?.includes("ad.read")){const classic=link("Find in Classic AD ↗","/ad?"+new URLSearchParams({entra:data.id||id,tenant:data.tenant_id||tenant}),"button button-quiet");classic.id="classic-ad-link";$("#entra-link").parentElement.append(classic);}
      }
      const activity=data.activity || (type === "activity" ? data : {});
      const hasActivity=!!activity.basis || list(activity.people).length>0;
      $("#activity-note").hidden=!hasActivity;
      $("#activity-note").textContent=activity.ranking_available ? `${activity.frequency_ranking_reason} ${activity.window_note || ""}` : `The activity JSON records one latest user for each application/day. Sort by Most observations to compare appearances in those records; one person may appear for several applications on the same day. The JSON does not contain complete per-user sign-in totals, so this is not a ranking of total user activity.${activity.window_note ? ` ${activity.window_note}` : ""}`;
      document.querySelector('#all-activity-people')?.remove();if(activity.people_has_more&&activity.people_url){const all=link(`View all ${activity.people_total} people with activity`,activity.people_url,'text-button');all.id='all-activity-people';$('#activity-note').after(all);}
      if(type==='user'||type==='business-unit'){
        $('#user-detail').hidden=false;window.SamObjects.render($('#user-detail'),data,{type,id:data.id||id,lookup:params.get('lookup')||'',tenant:data.tenant_id||tenant,workspace:window.samTenant||'DSUS',tab:params.get('tab')||''});
        $('#object-content').hidden=true;$('#relationship-note').hidden=true;$('#export').hidden=true;$('#load-error').hidden=true;
        $('#object-description').textContent=type==='user'?'Collected directory profile, groups, Microsoft 365 usage and applications.':'Portfolio business lines and their related users and applications.';
        $('#evidence-footer').textContent='Viewing retained tenant data; no collection is started.';return;
      }
      renderMetrics(data,activity);renderSources(data,activity);renderRelated(data);
      $("#object-warnings").replaceChildren(...list(data.warnings).map(warning=>node("p","",warning)));
      const departments=[...new Set(data.paged?data.stats.departments:state.people.map(person=>person.department).filter(Boolean))].sort((a,b)=>a.localeCompare(b));
      const selected=$("#department-filter").value;
      $("#department-filter").replaceChildren(new Option("All departments",""),...departments.map(department=>new Option(department,department)),new Option("Not recorded","__unknown"));
      if([...$("#department-filter").options].some(option=>option.value===selected))$("#department-filter").value=selected;
      if(relationshipType&&!state.loaded)$("#sort").value="name";
      if(type === "activity" && !state.loaded)$("#sort").value=activity.ranking_available ? "signins" : "recent";
      $("#activity-column").textContent=activity.ranking_available ? "Successful / total sign-ins" : "Recorded observations";
      state.loaded=true;renderPeople();$("#load-error").hidden=true;$("#object-content").hidden=false;$("#export").disabled=false;
      $("#evidence-footer").textContent=`${number(data.paged?data.stats.people:state.people.length)} distinct people · Counts refreshed from connected source evidence`;
    } catch(error) {
      if(!state.data){
        $("#object-name").textContent="Connected record unavailable";$("#object-description").textContent=selfProfile?"Your profile is resolved from your signed-in email and collected directory data.":"Open a user, group or application from its report, or return to Portfolio.";
        $("#object-content").hidden=true;$("#export").disabled=true;$("#evidence-footer").textContent="Evidence unavailable";$("#relationship-note").hidden=true;
        if(!selfProfile&&!$("#return-portfolio")){const back=link("Return to Portfolio","/?view=portfolio","button button-quiet");back.id="return-portfolio";back.target="_self";$("#load-error").after(back);}
      }
      $("#load-error").textContent=`Unable to load ${selfProfile?'your profile':'connected evidence'}. ${error.name==='AbortError'?'The request timed out. Select Refresh to retry.':error.message}`;$("#load-error").hidden=false;}
    finally{clearTimeout(timeout);progress?.stop();state.loading=false;$("#refresh").disabled=false;$("#object-content").setAttribute("aria-busy","false");if(state.queued){state.queued=false;load();}}
  }
  function renderMetrics(data,activity) {
    const observed=data.relationship_page?data.stats.activity:data.paged?data.stats.people:Object.hasOwn(activity,"people") ? state.people.filter(person=>person.activity_observed).length : null;
    const metrics=[
      [type === "activity" ? "Observed people" : "Connected people",data.paged?data.stats.people:state.people.length,"Distinct user IDs across the loaded evidence"],
      [type === "user" ? "Connected groups" : "Observed assigned people",type === "activity" ? null : type === "user" ? list(data.groups).length : data.relationship_page?data.stats.assigned:state.people.filter(person=>person.assigned).length,type === "package" ? "People in package resources" : "Collected assignment or membership evidence"],
      ["People with observed activity",observed,"Latest-user observations in daily activity records"],
      ["Application sign-in events · 30 days",activity.sign_in_count,"Separate from latest-user activity observations"],
    ];
    $("#object-metrics").replaceChildren(...metrics.map(([label,value,note])=>append(node("article","metric"),node("div","metric-label",label),node("div","metric-value",number(value)),node("p","metric-note",note))));
  }
  function renderSources(data,activity) {
    const relevant={activity:["access","users"],group:["groups","governance","users","assignments","packages"],package:["packages","governance","groups","enterprise","users"],user:["users","groups","assignments","packages","access"],application:["enterprise","assignments","groups","users","packages","provisioning","access"]};
    const sources=list(data.sources).filter(source=>(relevant[type] || []).includes(source.id));
    const collections={enterprise:"Resources",groups:type === "user"?"Members":"Resources",governance:"Resources",provisioning:"Resources",assignments:"Records",access:type === "activity" || type === "user"?"DailyActivity":"Records",users:"Users",packages:"Packages"};
    if(!sources.length && activity.source_completed_at)sources.push({id:"access",label:"Enterprise app access",source_completed_at:activity.source_completed_at});
    $("#source-links").replaceChildren(...sources.map(source=>append(node("div","object-source-link"),link(source.label || source.id,`/service/sources?${new URLSearchParams({source:source.id,collection:collections[source.id] || "",q:type === "activity" ? "" : id})}`),node("span","",`Collected ${date(source.source_completed_at)}`),source.imported_at?node("span","",`Ingested ${date(source.imported_at)}`):null)));
    if(!sources.length)$("#source-links").replaceChildren(node("p","small-label","Collection dates were not recorded for this evidence."));
  }
  function renderRelated(data) {
    const columns=[];
    if(list(data.owned_portfolio).length){
      const owned=node("ul");data.owned_portfolio.forEach(asset=>owned.append(append(node("li"),link(asset.name,`/?asset=${encodeURIComponent(asset.id)}`),node("span","cell-secondary",`${asset.role.replaceAll("_"," ")} · ${asset.basis}`))));
      if(data.owned_portfolio_has_more)owned.append(append(node('li'),link(`View all ${data.owned_portfolio_total} ownership assignments`,`/?${new URLSearchParams({owner:data.id,tenant:data.tenant_id||window.samTenant||'DSUS'})}`)));
      columns.push(append(node("section"),node("h3","","Owned portfolio entries"),owned));
    }
    [["Groups","group",data.groups],["Access packages","package",data.packages],["Applications","application",data.applications]].forEach(([label,kind,values])=>{
      if(!list(values).length)return;const ul=node("ul");
      values.forEach(value=>{const objectId=value.service_principal_id || value.id,tenantId=value.tenant_id || data.tenant_id || tenant;append(ul,append(node("li"),link(value.name || value.display_name || objectId,portal(kind,objectId,tenantId)),link(`${number(value.user_count)} people ↗`,objectUrl(kind,objectId,tenantId),"object-count-link")));});
      columns.push(append(node("section"),node("h3","",`${label} (${number(values.length)})`),ul));
    });
    $("#related-objects").replaceChildren(...columns);$("#related-section").hidden=!columns.length;
  }
  function filteredPeople() {
    const q=String($("#search").value||"").trim().toLocaleLowerCase(),department=$("#department-filter").value,evidence=$("#evidence-filter").value,sort=$("#sort").value;
    const rows=state.data?.paged?state.people:state.people.filter(person=>{
      if(q && ![person.id,person.display_name,person.upn,person.mail,person.department,person.business_unit,...list(person.group_names)].filter(Boolean).join(" ").toLocaleLowerCase().includes(q))return false;
      if(department && (department === "__unknown" ? !!person.department : department !== person.department))return false;
      if(evidence === "direct" && !person.direct_assignment)return false;
      if(evidence === "group" && !list(person.group_ids).length && type !== "group")return false;
      if(evidence === "activity" && !person.activity_observed)return false;return true;
    }).sort((a,b)=>{
      if(sort === "signins"){const compare=(b.successful_sign_in_count ?? -1)-(a.successful_sign_in_count ?? -1);if(compare)return compare;}
      if(sort === "days"){const compare=(b.recorded_days ?? -1)-(a.recorded_days ?? -1);if(compare)return compare;}
      if(sort === "recent" || sort === "days"){const compare=(Date.parse(b.last_sign_in_at)||0)-(Date.parse(a.last_sign_in_at)||0);if(compare)return compare;}
      return String(a.display_name || a.upn || a.id).localeCompare(String(b.display_name || b.upn || b.id),undefined,{sensitivity:"base"});
    });
    const columns=[['name','Person',r=>r.display_name||r.upn||r.id],['department','Department',r=>r.department],['evidence','Relationship evidence',r=>[r.direct_assignment?'Direct assignment':'',r.group_ids?.length?'Group membership':'',r.activity_observed?'Activity observed':''].filter(Boolean).join(', ')],['signins','Total sign-ins / observations',r=>r.sign_in_count??r.recorded_days,'number'],['last','Last recorded activity',r=>r.last_sign_in_at],['id','Object',r=>r.id||r.user_id]];
    return window.SamTable?.configure('people',columns.map(([key,label,get,type])=>({key,label,get,type})),rows,()=>{state.page=1;reloadPeople();},!!state.data?.paged)||rows;
  }
  function renderPeople() {
    const rows=filteredPeople(),total=state.data?.paged?state.data.total:rows.length,pages=Math.max(1,Math.ceil(total/state.pageSize));state.page=Math.min(state.page,pages);const start=(state.page-1)*state.pageSize;
    $("#people-rows").replaceChildren(...(state.data?.paged?rows:rows.slice(start,start+state.pageSize)).map(person=>{
      const personId=person.id || person.user_id,tenantId=person.tenant_id || state.data.tenant_id || tenant;
      const name=append(node("td"),link(person.display_name || person.upn || personId,portal("user",personId,tenantId),"person-name"),node("div","cell-secondary",person.upn || person.mail || ""));
      const department=append(node("td"),node("span","",person.department || "—"),person.business_unit?addBusinessUnit(person,tenantId):null);
      const badges=node("div","evidence-badges");if(person.direct_assignment)append(badges,node("span","","Direct assignment"));if(list(person.group_ids).length || type === "group")append(badges,node("span","","Group membership"));if(person.activity_observed)append(badges,node("span","","Activity observed"));if(type === "package" && person.assigned)append(badges,node("span","","Package resource"));if(!badges.childElementCount)append(badges,node("span","","Collected user"));
      const evidence=append(node("td"),badges,list(person.group_names).length?node("div","person-groups",person.group_names.join(" · ")):null);
      const observations=append(node("td","cell-number"),node("span","",(person.sign_in_count == null ? number(person.recorded_days) : `${number(person.successful_sign_in_count)} / ${number(person.sign_in_count)}`)),person.application_count?node("div","cell-secondary",`${number(person.application_count)} applications`):null);
      return append(node("tr"),name,department,evidence,observations,node("td","",date(person.last_sign_in_at)),append(node("td"),link("Relationships ↗",objectUrl("user",personId,tenantId))));
    }));
    window.SamTable?.attach($("#people-rows").closest("table"),"people");
    $("#result-count").textContent=`${number(total)} of ${number(state.data.paged?state.data.stats.people:state.people.length)} people`;$("#people-empty").hidden=rows.length>0;
    $("#page-range").textContent=total?`Showing ${number(start+1)}–${number(Math.min(start+state.pageSize,total))} of ${number(total)}`:"Showing 0 people";
    $("#page-status").textContent=`Page ${state.page} of ${pages}`;$("#previous-page").disabled=state.page===1;$("#next-page").disabled=state.page===pages;
  }
  function csvCell(value) { let text=String(value ?? "");if(/^[\s]*[=+\-@]|^[\t\r\n]/.test(text))text="'"+text;return '"'+text.replaceAll('"','""')+'"'; }
  function exportPeople() {
    if(state.data?.paged){const q=state.data.relationship_page?peopleQuery():activityQuery();q.set('format','csv');const a=document.createElement('a');a.href=(state.data.relationship_page?'/api/objects/people?':'/api/it/activity?')+q;a.click();return;}
    const headers=["user_id","display_name","upn","mail","department","business_unit","direct_assignment","group_ids","group_names","recorded_days","successful_sign_ins","total_sign_ins","last_recorded_activity","evidence_basis"];
    const rows=filteredPeople().map(person=>[person.id || person.user_id,person.display_name,person.upn,person.mail,person.department,person.business_unit,person.direct_assignment,list(person.group_ids).join("; "),list(person.group_names).join("; "),person.recorded_days,person.successful_sign_in_count,person.sign_in_count,person.last_sign_in_at,person.activity_observed?(state.data.activity?.basis || state.data.basis || "Latest recorded user per application/day"):"Collected assignment or membership"]);
    const blob=new Blob(["\uFEFF"+[headers,...rows].map(row=>row.map(csvCell).join(",")).join("\r\n")],{type:"text/csv;charset=utf-8"}),url=URL.createObjectURL(blob),anchor=document.createElement("a");anchor.href=url;anchor.download=window.SamTable.reportFilename(window.samTenant||'DSUS',`entra-${type}-people`,'csv');anchor.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
  }
  $("#filters").addEventListener("submit",event=>event.preventDefault());$("#search").addEventListener("input",()=>{state.page=1;clearTimeout(state.searchTimer);state.searchTimer=setTimeout(reloadPeople,250);});["department-filter","evidence-filter","sort"].forEach(id=>$("#"+id).addEventListener("change",()=>{state.page=1;reloadPeople();}));
  $("#reset-filters").addEventListener("click",()=>{$("#filters").reset();if(type==="activity")$("#sort").value="recent";state.page=1;reloadPeople();});$("#previous-page").addEventListener("click",()=>{state.page--;reloadPeople();});$("#next-page").addEventListener("click",()=>{state.page++;reloadPeople();});$("#refresh").addEventListener("click",load);$("#export").addEventListener("click",exportPeople);
  load();
})();
