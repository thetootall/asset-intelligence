"use strict";
window.PortfolioApprovals=(()=>{
  const stores=new Map(),mounts=new WeakMap(),PAGE_SIZE=20;
  const el=(tag,cls,text)=>{const n=document.createElement(tag);n.className=cls||"";if(text!==undefined)n.textContent=text;return n;};
  const list=v=>Array.isArray(v)?v:[];
  const assetIds=row=>Array.isArray(row.asset_ids)?row.asset_ids:row.asset_id?[row.asset_id]:[];
  const workspace=()=>window.samTenant||"DSUS";
  const icons={approve:"M5 12l4 4L19 6",change:"m16 3 5 5-12 12-6 1 1-6Z M13 6l5 5",assign:"M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2 M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8 M20 8v6 M17 11h6",save:"M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h12l4 4v12a2 2 0 0 1-2 2Z M7 3v6h10V3 M7 21v-8h10v8",cancel:"m6 6 12 12 M6 18 18 6",refresh:"M20 7v5h-5 M4 17v-5h5 M6 7a7 7 0 0 1 12-1l2 3 M4 15l2 3a7 7 0 0 0 12-1",previous:"m15 5-7 7 7 7",next:"m9 5 7 7-7 7",back:"m12 5-7 7 7 7 M5 12h15"};
  function iconButton(label,kind,run,primary=false){const b=el("button","approval-icon"+(primary?" primary":""));b.type="button";b.title=label;b.setAttribute("aria-label",label);b.innerHTML='<svg viewBox="0 0 24 24" aria-hidden="true"><path d="'+icons[kind]+'"/></svg>';b.addEventListener("click",run);return b;}
  function button(label,run,cls="button button-quiet"){const b=el("button",cls,label);b.type="button";b.addEventListener("click",run);return b;}
  function store(){const k=workspace();if(!stores.has(k)){const requested=new URLSearchParams(window.location.search).get("approval");stores.set(k,{data:null,loading:null,status:"Active",search:"",page:1,selected:requested,requested,drafts:new Map()});}return stores.get(k);}
  function reset(){stores.delete(workspace());}
  function unmount(root){mounts.get(root)?.dispose?.();mounts.delete(root);}
  function names(ids,choices){return list(ids).map(id=>choices.find(c=>c.id===id)?.name||id).join(", ");}
  function itemHref(kind,id,tenant){
    const q=new URLSearchParams({workspace:workspace()});
    if(kind==="svr"){q.set("source","svr");q.set("collection","Records");q.set("field","SvrRequestKey");q.set("value",id);q.set("filters",JSON.stringify([{column:"SvrRequestKey",type:"text",op:"eq",value:id}]));q.set("open_record","true");return "/insights/explorer?"+q;}
    if(kind==="asset"){q.set("asset",id);return "/?"+q;}
    q.set("service_principal",id);q.set("tenant",tenant||workspace());return "/it?"+q;
  }
  function itemLink(kind,id,name,tenant){const a=el("a","approval-item-link",name||id);a.href=itemHref(kind,id,tenant);a.target="_blank";a.rel="noopener noreferrer";a.title="Open "+(name||id)+" in Asset Intelligence (new window)";const mark=el("span",""," ↗");mark.setAttribute("aria-hidden","true");a.append(mark);return a;}
  async function all(api,params={}){return api("/api/portfolio/approvals?"+new URLSearchParams({offset:0,limit:PAGE_SIZE,...params}));}
  function payload(row,generation,changes={}){return {svr_key:row.svr_key,version:row.version,evidence_version:generation,status:"Approved",asset_ids:[...assetIds(row)],service_principal_ids:[...list(row.service_principal_ids)],entra_not_applicable:!!row.entra_not_applicable,reason:"Reviewed the proposed SVR, asset and Entra identity alignment.",evidence:row.svr_key,...changes};}
  function filtered(rows,status,search){const q=search.trim().toLowerCase();return rows.filter(r=>(!status||(status==="Active"?["Pending","Deferred"].includes(r.status):status==="Completed"?["Approved","Not applicable"].includes(r.status):r.status===status))&&(!q||JSON.stringify([r.svr_key,r.name,r.business_unit,r.svr_status,r.assignment,r.asset_candidates,r.entra_candidates,r.warnings,r.report]).toLowerCase().includes(q)));}
  function description(value){const parts=[];const visit=v=>{if(typeof v==="string"){parts.push(v);return;}if(Array.isArray(v)){v.forEach(visit);return;}if(v?.text)parts.push(v.text);if(v?.content)visit(v.content);};visit(value);return parts.join("\n");}
  async function mount(root,{api,readOnly=false}){
    unmount(root);const state=store(),scope=workspace(),key="portfolio-approvals:"+scope,token={};mounts.set(root,token);
    let request=0,pane=null,inbox=null,busy=false,queued=false,searchTimer,mode="view",current=null,observer=null;
    const active=()=>root.isConnected&&store()===state&&mounts.get(root)===token&&workspace()===scope;
    const fit=()=>{if(active()&&inbox)inbox.style.height=Math.max(300,window.innerHeight-inbox.getBoundingClientRect().top-16)+"px";};
    window.addEventListener("resize",fit);token.dispose=()=>{request++;clearTimeout(searchTimer);observer?.disconnect();window.removeEventListener("resize",fit);};
    function query(){const q=window.SamTable?.query(key)||{};return {offset:(state.page-1)*PAGE_SIZE,limit:PAGE_SIZE,status:state.status,search:state.search,sort:q.sort||"svr",direction:q.direction||"asc",filters:JSON.stringify(q.filters||[])};}
    async function refresh(){if(busy){queued=true;return;}const n=++request,criteria=JSON.stringify(query());busy=true;try{const data=await all(api,query());if(!active()||n!==request)return;if(criteria!==JSON.stringify(query())){queued=true;return;}state.data=data;mode="view";busy=false;draw();window.dispatchEvent(new Event("sam-approvals-changed"));}catch(e){if(active())showError(e.message);}finally{busy=false;if(queued&&active()){queued=false;refresh();}}}
    function showError(text){const error=pane?.querySelector(".approval-pane-error");if(error){error.textContent=text;error.hidden=false;}}
    function writable(data,row){return data.can_write&&!readOnly&&!row.source_missing;}
    function selectedRecord(){return current?.records?.[0];}
    async function select(id,focus=false){
      if(busy)return;state.selected=id;mode="view";const n=++request;current=null;
      root.querySelectorAll(".approval-list-item").forEach(b=>b.setAttribute("aria-current",String(b.dataset.key===id)));
      inbox?.classList.toggle("show-detail",focus);pane.replaceChildren(el("p","approval-empty","Loading approval…"));pane.setAttribute("aria-busy","true");
      try{const data=await api("/api/portfolio/approvals?"+new URLSearchParams({svr_key:id,choices:true}));if(!active()||n!==request)return;if(!data.records.length)throw new Error("This approval is no longer available to you. Refresh the inbox.");current=data;renderDetail();}
      catch(e){if(active()&&n===request)pane.replaceChildren(el("p","approval-empty",e.message),button("Refresh inbox",refresh));}
      finally{if(active()&&n===request)pane.removeAttribute("aria-busy");}
    }
    async function write(path,body){
      if(!active()||busy)return;busy=true;const n=request,selected=state.selected;
      pane.querySelectorAll("button,fieldset").forEach(e=>e.disabled=true);
      try{await api(path,{method:"PUT",body:JSON.stringify(body)});if(!active()||n!==request)return;state.drafts.delete(selected);busy=false;await refresh();}
      catch(e){if(active()&&n===request){busy=false;renderDetail();showError(e.message);}}
      finally{busy=false;}
    }
    function approve(){const row=selectedRecord();if(!row||!writable(current,row))return;if(!row.ready||!assetIds(row).length||(!row.service_principal_ids.length&&!row.entra_not_applicable)){mode="edit";renderDetail();return;}write("/api/portfolio/approvals",payload(row,current.evidence_version));}
    function section(title){const s=el("section","approval-section");s.append(el("h3","",title));return s;}
    function objectLink(type,id,label,lookup="",tenant=scope){const a=el("a","approval-item-link",label||id);a.href="/objects?"+new URLSearchParams({type,id,lookup,tenant,workspace:scope});a.dataset.platformWindow="true";a.target="_blank";a.rel="noopener noreferrer";return a;}
    function catalogLookup(data,kind){
      if(!data.choices?.remote)return undefined;
      return async (q,ids)=>{
        const params=new URLSearchParams({kind,limit:ids?.length?200:20});if(q)params.set("q",q);if(ids?.length)params.set("ids",JSON.stringify(ids));
        const result=await api("/api/portfolio/approvals?"+params),key={asset:"assets",application:"applications",assignee:"assignees",user:"owners"}[kind];
        for(const record of result.records||[]){const index=data.choices[key].findIndex(r=>r.id===record.id);if(index<0)data.choices[key].push(record);else data.choices[key][index]=record;}
        return {...result,records:(result.records||[]).map(r=>({...r,kind:kind==="assignee"?"user":kind,name:kind==="asset"?r.name+" · "+(r.business_unit||"BU unspecified"):r.name,directory_id:r.directory_id||r.tenant,tenant:scope}))};
      };
    }
    function requestContext(data,compact=false,draft=null){
      const t=data.ticket||{},s=section("ITSEC request context"),dl=el("dl","approval-context");
      const fields=[["Requesting organization / business unit",t.BusinessUnit],["Requester (ITSEC reporter)",t.Reporter],["Requester email",t.ReporterEmail],["Application owner",t.ApplicationOwner]];
      if(!compact)fields.push(["Vendor / product",t.VendorName||t.OfficialApplicationName],["Derived owner",t.Owner],["Owner basis",t.OwnerRule||t.OwnerSource],["ITSEC assignee",t.Assignee],["ITSEC assignee email",t.AssigneeEmail],["Created by",t.Creator],["Creator email",t.CreatorEmail],["Submitted",t.CreatedDate],["Updated",t.UpdatedDate],["Resolution",t.Resolution],["Priority",t.Priority]);
      for(const [label,value] of fields){
        const pair=el("div"),term=el("dt","",label),valueNode=el("dd","",typeof value==="string"&&value.trim()?value:"Not recorded in ITSEC");
        if(label==="Requesting organization / business unit"&&value){valueNode.replaceChildren();for(const unit of value.split(/[;,]/).map(v=>v.trim()).filter(Boolean)){if(valueNode.childNodes.length)valueNode.append(document.createTextNode(" · "));valueNode.append(objectLink("business-unit",unit,unit));}}
        if(["Requester (ITSEC reporter)","Requester email"].includes(label)&&t.ReporterEmail)valueNode.replaceChildren(objectLink("user","",value||t.ReporterEmail,t.ReporterEmail));
        if(label==="Application owner"&&compact&&!draft){
          const selected=assetIds(data.records?.[0]||{}).map(id=>data.choices?.assets?.find(a=>a.id===id)).filter(Boolean);
          if(selected.length){term.textContent="Application owners (portfolio business owners)";valueNode.replaceChildren();for(const asset of selected){const owner=el("div");owner.append(document.createTextNode(asset.name+": "));if(asset.business_owner_ids?.length){const labels=String(asset.business_owner||"").split(";").map(v=>v.trim());asset.business_owner_ids.forEach((id,i)=>{if(i)owner.append(document.createTextNode("; "));owner.append(objectLink("user",id,labels[i]||id,"",asset.tenant||scope));});}else owner.append(asset.business_owner?objectLink("user",asset.business_owner_id||"",asset.business_owner,asset.business_owner_id?"":asset.business_owner,asset.tenant||scope):el("span","","Not recorded in portfolio"));valueNode.append(owner);}valueNode.append(el("p","section-hint","ITSEC reports: "+(t.ApplicationOwner||"Not recorded")));}
        }
        if(label==="Application owner"&&draft&&data.can_edit_owner&&!readOnly){
          term.textContent="Application owners (portfolio business owners)";
          const choices=list(data.choices.owners).map(u=>({...u,tenant:scope})),picker=el("div"),hint=el("p","section-hint"),currentOwners=[...new Set(draft.asset_ids.map(id=>data.choices.assets.find(a=>a.id===id)?.business_owner).filter(Boolean))];
          if(!Array.isArray(draft.owner_ids)){const lists=draft.asset_ids.map(id=>data.choices.assets.find(a=>a.id===id)).filter(Boolean).map(a=>Array.isArray(a.business_owner_ids)?a.business_owner_ids:a.business_owner_id?[a.business_owner_id]:[]);draft.owner_ids=lists.length&&lists.every(ids=>JSON.stringify([...ids].sort())===JSON.stringify([...lists[0]].sort()))?[...lists[0]]:[];}
          const drawOwner=()=>picker.replaceChildren(window.DirectoryPicker.create({label:"Application owners",kind:"user",tenant:scope,lookup:catalogLookup(data,"user"),records:choices,selected:draft.owner_ids||[],multiple:true,onChange:ids=>{draft.owner_ids=ids;draft.owner_changed=true;hint.textContent="Owner change will apply to all selected software assets when you save.";},href:u=>objectLink("user",u.id,u.name,"",u.directory_id||scope).href}));
          drawOwner();hint.textContent="Choose the complete owner list for all selected software assets. Current portfolio owner(s): "+(currentOwners.join(", ")||"Not recorded")+". ITSEC reports: "+(t.ApplicationOwner||"Not recorded")+".";
          const copy=button("Copy requester",async()=>{copy.disabled=true;try{
            const email=(t.ReporterEmail||"").trim().toLowerCase();let matches=choices.filter(u=>email&&[u.upn,u.mail].some(v=>String(v||"").toLowerCase()===email));
            if(data.choices.remote){const found=await api("/api/portfolio/approvals?"+new URLSearchParams({kind:"user",names:JSON.stringify([email]),limit:2}));if(!active()||current!==data)return;matches=found.records||[];}
            if(matches.length!==1){hint.textContent=matches.length?"The requester matches multiple directory users. Select the intended owner by name.":"The requester has no exact directory email match. Search for the correct owner by name.";return;}
            if(!choices.some(u=>u.id===matches[0].id))choices.push({...matches[0],tenant:scope});
            draft.owner_ids=[...new Set([...(draft.owner_ids||[]),matches[0].id])];draft.owner_changed=true;drawOwner();hint.textContent="Requester selected. Save to apply this owner to all selected software assets.";
          }catch(e){hint.textContent=e.message;}finally{copy.disabled=!t.ReporterEmail;}});copy.disabled=!t.ReporterEmail;
          const ownerFields=el("fieldset","approval-fields");ownerFields.append(picker,copy,hint);valueNode.replaceChildren(ownerFields);
        }
        pair.append(term,valueNode);dl.append(pair);
      }
      s.append(dl);if(!t.BusinessUnit)s.append(el("p","section-hint","The requesting organization is missing from the collected ITSEC business-unit field. An email domain is not treated as an organization match."));
      if(!compact&&t.Summary)s.append(el("p","approval-description",t.Summary));return s;
    }
    function renderDetail(){
      if(!active()||!current)return;const data=current,row=selectedRecord();if(!row)return;
      pane.replaceChildren();pane.setAttribute("aria-label","Approval details "+row.svr_key);
      const header=el("header","approval-detail-header"),identity=el("div","approval-detail-title");identity.append(el("p","approval-kicker",row.svr_key),el("h2","",row.name||"SVR alignment"));
      const canAssign=data.can_assign&&!readOnly;
      const assignmentPicker=(draft,changed=()=>{})=>window.DirectoryPicker.create({label:"Assigned user",kind:"user",tenant:scope,lookup:catalogLookup(data,"assignee"),records:list(data.choices.assignees).map(u=>({...u,tenant:scope})),selected:draft.assignee_id?[draft.assignee_id]:[],onChange:ids=>{draft.assignee_id=ids[0]||null;changed();}});
      const saveAssignment=draft=>{if(canAssign)write("/api/portfolio/approvals/assignment",{svr_key:row.svr_key,version:row.assignment?.version||0,assignee_id:draft.assignee_id,reason:draft.reason.trim()});};
      identity.lastElementChild.title=row.name||"SVR alignment";
      const actions=el("div","approval-detail-actions");actions.setAttribute("role","toolbar");actions.setAttribute("aria-label","Approval actions");
      const back=iconButton("Back to inbox","back",()=>inbox.classList.remove("show-detail"));back.classList.add("approval-mobile-back");actions.append(back);
      header.append(identity,actions);const content=el("div","approval-detail-content"),error=el("p","form-error approval-pane-error");error.setAttribute("role","alert");error.hidden=true;content.append(error);pane.append(header,content);
      if(mode!=="view"){
        const form=el("form","approval-inline-form"),fields=el("fieldset","approval-fields");form.append(fields);content.append(form);
        const save=iconButton(mode==="assign"?"Save assignment":"Save approval","save",()=>form.requestSubmit(),true),cancel=iconButton("Cancel changes","cancel",()=>{state.drafts.delete(row.svr_key);mode="view";renderDetail();});actions.append(save,cancel);
        const draftKey=row.svr_key,prior=state.drafts.get(draftKey),draft=prior?.mode===mode?prior:mode==="assign"?{mode,assignee_id:row.assignment?.assignee_id||null,reason:"Please review this SVR and catalog alignment."}:{mode,asset_ids:[...assetIds(row)],service_principal_ids:[...list(row.service_principal_ids)],entra_not_applicable:!!row.entra_not_applicable,status:row.status==="Pending"?"Approved":row.status,reason:row.decision?.reason||"Reviewed the SVR scope and selected catalog identities."};state.drafts.set(draftKey,draft);
        const label=(title,input)=>{const l=el("label","form-field",title);l.append(input);fields.append(l);};
        const status=el("select");for(const v of [...(writable(data,row)?["Approved","Deferred","Not applicable"]:[]),...(canAssign?["Assign"]:[])])status.add(new Option(v,v));status.value=mode==="assign"?"Assign":draft.status;
        status.addEventListener("change",()=>{
          if(status.value==="Assign"){state.drafts.set(draftKey,{mode:"assign",assignee_id:row.assignment?.assignee_id||null,reason:"Please review this SVR and catalog alignment.",reviewDraft:draft});mode="assign";renderDetail();}
          else if(mode==="assign"){state.drafts.set(draftKey,{...(draft.reviewDraft||{asset_ids:[...assetIds(row)],service_principal_ids:[...list(row.service_principal_ids)],entra_not_applicable:!!row.entra_not_applicable,reason:"Reviewed the SVR scope and selected catalog identities."}),mode:"edit",status:status.value});mode="edit";renderDetail();}
          else draft.status=status.value;
        });label("Disposition",status);
        if(mode==="assign"){
          content.insertBefore(el("p","section-hint","Choose who should respond. Reassignment immediately removes the previous assignee's access."),form);
          fields.append(assignmentPicker(draft));
        }else{
          content.insertBefore(requestContext(data,true,draft),form);
          content.insertBefore(el("p","section-hint","Select all software assets and Entra applications covered by this SVR. Each selection adds to the list; remove a chip to unlink it, then save above."),form);
          const assets=data.choices.assets.map(a=>({...a,kind:"asset",tenant:scope,name:a.name+" · "+(a.business_unit||"BU unspecified")}));
          const apps=data.choices.applications.map(a=>({...a,kind:"application",directory_id:a.tenant,tenant:scope}));
          fields.append(window.DirectoryPicker.create({label:"Software assets",kind:"asset",tenant:scope,lookup:catalogLookup(data,"asset"),records:assets,selected:draft.asset_ids,multiple:true,onChange:ids=>{draft.asset_ids=ids;},href:r=>itemHref("asset",r.id)}));
          fields.append(window.DirectoryPicker.create({label:"Entra applications",kind:"application",tenant:scope,lookup:catalogLookup(data,"application"),records:apps,selected:draft.service_principal_ids,multiple:true,onChange:ids=>{draft.service_principal_ids=ids;},href:r=>itemHref("application",r.id,r.directory_id)}));
          const noApp=el("input");noApp.type="checkbox";noApp.checked=draft.entra_not_applicable;noApp.addEventListener("change",()=>draft.entra_not_applicable=noApp.checked);const check=el("label","approval-checkbox");check.append(noApp,document.createTextNode("No Entra application applies"));fields.append(check);
        }
        const reason=el("textarea");reason.required=true;reason.maxLength=4000;reason.value=draft.reason;reason.addEventListener("input",()=>draft.reason=reason.value);label(mode==="assign"?"Assignment note":"Review note",reason);
        form.addEventListener("submit",e=>{e.preventDefault();if(busy||!active())return;
          if(mode==="assign"){saveAssignment(draft);return;}
          if(!writable(data,row))return;
          if(draft.status==="Approved"&&(!draft.asset_ids.length||(draft.service_principal_ids.length===0&&!draft.entra_not_applicable)||(draft.service_principal_ids.length>0&&draft.entra_not_applicable))){showError("Select one or more assets and Entra applications, or explicitly choose no applicable Entra app.");return;}
          if(draft.owner_changed&&draft.status!=="Not applicable"&&!draft.asset_ids.length){showError("Select the software assets that should receive this owner.");return;}
          const owner_updates=draft.owner_changed&&data.can_edit_owner&&draft.status!=="Not applicable"?draft.asset_ids.map(id=>({asset_id:id,version:data.choices.assets.find(a=>a.id===id)?.version,owner_ids:draft.owner_ids||[]})):[];
          write("/api/portfolio/approvals",payload(row,data.evidence_version,{status:draft.status,asset_ids:draft.status==="Not applicable"?[]:draft.asset_ids,service_principal_ids:draft.status==="Not applicable"?[]:draft.service_principal_ids,entra_not_applicable:draft.status==="Not applicable"?false:draft.entra_not_applicable,reason:draft.reason.trim(),owner_updates}));
        });return;
      }
      if(writable(data,row)){
        if(!["Approved","Not applicable"].includes(row.status))actions.append(iconButton("Approve","approve",approve,true));
        actions.append(iconButton("Change","change",()=>{mode="edit";renderDetail();}));
      }
      if(data.can_assign&&!readOnly)actions.append(iconButton(row.assignment?.assignee_id?"Reassign":"Assign","assign",()=>{mode="assign";renderDetail();}));
      const meta=el("div","approval-detail-meta");meta.append(el("span","approval-status",row.status),el("span","",row.business_unit||"Business unit unspecified"),el("span","","Assigned to "+(row.assignment?.assignee_upn||"nobody")));content.append(meta);
      if(canAssign){
        const prior=state.drafts.get(row.svr_key),draft=prior?.mode==="quickAssign"?prior:{mode:"quickAssign",assignee_id:row.assignment?.assignee_id||null,reason:"Assigned from the approval info pane."};
        const form=el("form","approval-assignment-form"),fields=el("fieldset","approval-fields"),save=iconButton("Save assignment","save",()=>form.requestSubmit(),true);
        save.disabled=prior?.mode!=="quickAssign";actions.append(save);
        fields.append(assignmentPicker(draft,()=>{state.drafts.set(row.svr_key,draft);save.disabled=false;}));form.append(fields);
        form.addEventListener("submit",e=>{e.preventDefault();if(!save.disabled&&!busy&&active())saveAssignment(draft);});content.append(form);
      }
      if(row.report)content.append(el("p","section-hint",row.report.outcome));
      const svr=section("Security review");svr.append(itemLink("svr",row.svr_key,row.svr_key),el("p","",(row.svr_status||"Unknown decision")+" · "+(row.assessment_type||"Assessment unspecified")));content.append(svr);
      content.append(requestContext(data,true));
      const asset=section("Software assets");for(const id of assetIds(row)){const a=data.choices.assets.find(a=>a.id===id),item=el("div","approval-linked-item");item.append(itemLink("asset",id,a?.name||id),el("p","section-hint",a?.business_unit||"Business unit unspecified"));asset.append(item);}if(!assetIds(row).length)asset.append(el("p","section-hint","No assets selected. Use Change to choose catalog records."));content.append(asset);
      const apps=section("Entra applications");for(const id of list(row.service_principal_ids)){const a=data.choices.applications.find(a=>a.id===id)||row.entra_candidates?.find(a=>a.id===id);const item=el("div","approval-linked-item");item.append(itemLink("application",id,a?.name||id,a?.tenant),el("p","section-hint",a?(a.sso_type||"SSO unknown")+" · "+(a.enabled===true?"Enabled":a.enabled===false?"Disabled":"Enabled state unknown"):"No longer in the accepted catalog"));apps.append(item);}if(!row.service_principal_ids?.length)apps.append(el("p","section-hint",row.entra_not_applicable?"No Entra application applies.":"No application selected. Use Change to choose a catalog record."));content.append(apps);
      if(row.warnings?.length||row.evidence_changed){const warnings=section("Review before approving");for(const warning of list(row.warnings))warnings.append(el("p","",warning));if(row.evidence_changed)warnings.append(el("p","","Evidence changed since the last review."));content.append(warnings);}
      const evidence=el("details","approval-section");evidence.append(el("summary","","Evidence and alternative matches"));
      evidence.append(requestContext(data));
      const text=description(data.ticket?.Description);if(text)evidence.append(el("p","approval-description",text));
      for(const [title,kind,rows] of [["Asset candidates","asset",row.asset_candidates],["Entra candidates","application",row.entra_candidates]]){evidence.append(el("h3","",title));for(const c of list(rows)){const p=el("div","approval-linked-item");p.append(itemLink(kind,c.id,c.name,c.tenant),el("p","section-hint",[c.business_unit,c.scope,c.basis,c.deployment,c.missing?"Unavailable in the current catalog":""].filter(Boolean).join(" · ")));evidence.append(p);}if(!rows?.length)evidence.append(el("p","section-hint","No alternative candidates recorded."));}
      if(row.related_svrs?.length){evidence.append(el("h3","","Related SVRs"));for(const id of row.related_svrs)evidence.append(itemLink("svr",id,id));}
      if(row.report)evidence.append(el("p","section-hint",row.report.source_name+" · "+row.report.prepared_date));content.append(evidence);
      const history=el("details","approval-section");history.append(el("summary","","Review history · latest 200 changes"));for(const a of list(data.history))history.append(el("p","section-hint",a.at+" · "+a.actor+" · "+(a.after_data?.assignment?"Assigned to "+(a.after_data.assignment.assignee_upn||"nobody"):a.after_data?.status||a.action)+" · "+a.after_data?.reason));if(!data.history?.length)history.append(el("p","section-hint","No saved review yet."));content.append(history);
      content.append(el("p","approval-authority","SVRs are authoritative for security approval. Implemented SSO is authoritative for deployment."));
    }
    function draw(){
      if(!active())return;request++;observer?.disconnect();const data=state.data,choices=data.choices||{assets:[],applications:[]};root.replaceChildren();
      inbox=el("section","approval-inbox");inbox.setAttribute("aria-label","Approval inbox");const toolbar=el("div","approval-inbox-toolbar"),toggle=el("div","approval-status-toggle");toggle.setAttribute("role","group");toggle.setAttribute("aria-label","Approval lifecycle");
      for(const value of ["Active","Completed"]){const b=button(value,()=>{if(busy)return;state.status=value;state.page=1;state.selected=null;refresh();},"approval-status-segment");b.setAttribute("aria-pressed",String(state.status===value));toggle.append(b);}
      toolbar.append(toggle,el("span","approval-inbox-count",((data.counts.Pending||0)+(data.counts.Deferred||0))+" active · "+((data.counts.Approved||0)+(data.counts["Not applicable"]||0))+" completed"));
      const columns=[{key:"svr",label:"SVR / product",get:r=>r.svr_key+" "+r.name},{key:"business_unit",label:"Business unit",get:r=>r.business_unit},{key:"assignee",label:"Assigned to",get:r=>r.assignment?.assignee_upn||"Unassigned"},{key:"asset",label:"Software assets",get:r=>names(assetIds(r),[...choices.assets,...list(r.asset_candidates)])},{key:"entra",label:"Entra application",get:r=>names(r.service_principal_ids,[...choices.applications,...list(r.entra_candidates)])},{key:"status",label:"Status",get:r=>r.status},{key:"reconciliation",label:"Reconciliation",get:r=>r.report?.outcome},{key:"warnings",label:"Review evidence",get:r=>list(r.warnings).join(" · ")}];
      const source=data.summary?data.records:filtered(data.records,state.status,state.search),rows=window.SamTable?.configure(key,columns,source,()=>{state.page=1;refresh();},!!data.summary)||source;
      if(window.SamTable){const tools=window.SamTable.toolbar(key),columns=tools.querySelector('.table-column-toggle');if(columns)columns.innerHTML='<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 4h18v16H3Z M9 4v16 M15 4v16"/></svg>';toolbar.append(tools);}if(data.summary){
        const csv=button("Export CSV",()=>exportRows('csv')),pdf=button("Report to PDF",()=>exportRows('pdf')),progress=el("span");
        window.SamTable?.reportAction(csv,'csv');window.SamTable?.reportAction(pdf,'pdf');toolbar.append(csv,pdf,progress);
        async function exportRows(kind){csv.disabled=pdf.disabled=true;try{let offset=0,records=[],generation;const criteria={...query(),limit:200};do{const page=await all(api,{...criteria,offset});if(generation&&generation!==page.generation)throw Error("Approvals changed during export. Retry to export one consistent queue.");generation=page.generation;records.push(...page.records);offset=page.next_offset;progress.textContent=`Preparing ${records.length} approvals…`;}while(offset!==null&&offset!==undefined);
          const values=records.map(r=>columns.map(c=>c.get(r)));
          if(kind==='pdf')await window.SamTable.printReport({title:'Portfolio approvals',context:scope+' · '+records.length+' matching approvals',headings:columns.map(c=>c.label),rows:values});
          else{const cell=v=>'"'+String(v??'').replace(/^[=+@-]/,"'$&").replaceAll('"','""')+'"';const contents='\uFEFF'+[columns.map(c=>c.label),...values].map(row=>row.map(cell).join(',')).join('\r\n');const u=URL.createObjectURL(new Blob([contents],{type:'text/csv;charset=utf-8'})),a=el('a');a.href=u;a.download=window.SamTable.reportFilename(scope,'Portfolio approvals','csv');a.click();setTimeout(()=>URL.revokeObjectURL(u),1000);}
          progress.textContent=records.length+' approvals exported';
        }catch(error){progress.textContent=error.message;}finally{csv.disabled=pdf.disabled=false;}}
      }toolbar.append(iconButton("Refresh inbox","refresh",refresh));
      const layout=el("div","approval-inbox-layout"),left=el("aside","approval-inbox-list"),searchbar=el("div","approval-searchbar");left.setAttribute("aria-label","Approvals");
      const search=el("input");search.type="search";search.placeholder="Search approvals";search.setAttribute("aria-label","Search approvals");search.value=state.search;search.addEventListener("input",()=>{state.search=search.value;state.page=1;clearTimeout(searchTimer);searchTimer=setTimeout(refresh,250);});searchbar.append(search);
      const sort=el("select");sort.setAttribute("aria-label","Sort approvals");for(const [id,name] of [["svr","Product / SVR"],["business_unit","Business unit"],["assignee","Assigned to"]])sort.add(new Option(name,id));sort.value=window.SamTable?.query(key).sort||"svr";sort.addEventListener("change",()=>{const q=window.SamTable.query(key);window.SamTable.restore(key,{...q,sort:sort.value,direction:"asc"});state.page=1;refresh();});searchbar.append(sort,el("p","section-hint",data.scope||"Assigned to you"));left.append(searchbar);
      const total=data.summary?data.total:rows.length,pages=Math.max(1,Math.ceil(total/PAGE_SIZE));state.page=Math.min(state.page,pages);const shown=data.summary?rows:rows.slice((state.page-1)*PAGE_SIZE,state.page*PAGE_SIZE);
      if(!shown.some(r=>r.svr_key===state.selected))state.selected=shown[0]?.svr_key||null;
      const ul=el("ul","approval-message-list");ul.setAttribute("aria-label","Approval tasks");
      for(const [index,row] of shown.entries()){
        const li=el("li"),b=button("",()=>select(row.svr_key,true),"approval-list-item");b.dataset.key=row.svr_key;b.setAttribute("aria-current",String(state.selected===row.svr_key));
        b.title=row.name||row.svr_key;
        b.append(el("span","approval-list-top",row.svr_key+" · "+row.status),el("strong","",row.name||"SVR alignment"),el("span","approval-list-meta",row.business_unit||"Business unit unspecified"),el("span","approval-list-meta",row.assignment?.assignee_upn||"Unassigned"));
        b.addEventListener("keydown",e=>{if(!["ArrowDown","ArrowUp"].includes(e.key))return;e.preventDefault();const target=Math.max(0,Math.min(shown.length-1,index+(e.key==="ArrowDown"?1:-1)));ul.children[target].querySelector("button").focus();select(shown[target].svr_key);});li.append(b);ul.append(li);
      }
      if(!shown.length)ul.append(el("li","approval-empty","No approvals match these filters."));left.append(ul);
      const footer=el("div","approval-list-footer"),previous=iconButton("Previous page","previous",()=>{if(!busy){state.page--;state.selected=null;refresh();}}),next=iconButton("Next page","next",()=>{if(!busy){state.page++;state.selected=null;refresh();}});previous.disabled=state.page<=1;next.disabled=state.page>=pages;footer.append(el("span","",total+" items · "+state.page+" / "+pages),previous,next);left.append(footer);
      pane=el("section","approval-detail-pane");pane.setAttribute("aria-label","Approval details");layout.append(left,pane);inbox.append(toolbar,layout);root.append(inbox);fit();
      if(typeof ResizeObserver!=="undefined"){observer=new ResizeObserver(fit);observer.observe(document.querySelector('.page-heading')||root);}
      if(state.selected)select(state.selected);else pane.append(el("div","approval-empty","Select an approval to review its details."));
    }
    if(!state.data){root.replaceChildren(el("p","loading-card","Loading approval inbox…"));try{
      if(state.requested){const detail=await api("/api/portfolio/approvals?"+new URLSearchParams({svr_key:state.requested}));if(!active())return;const row=detail.records[0];state.status=["Approved","Not applicable"].includes(row?.status)?"Completed":"Active";state.search=state.requested;state.requested=null;}
      state.loading??=all(api,query());state.data=await state.loading;state.loading=null;if(!active())return;
    }catch(e){state.loading=null;if(active())root.replaceChildren(el("p","form-error",e.message),button("Retry",refresh));return;}}

    draw();
  }
  async function assetPane(root,assetId,api){
    root.append(el("p","section-hint","Loading approved SVR alignments…"));
    try{const data=await all(api,{asset_id:assetId,limit:50});if(!root.isConnected)return;root.replaceChildren();
      for(const row of data.records){const section=el("div","related-shadow-app");section.append(itemLink("svr",row.svr_key,row.svr_key+" · "+row.name),el("p","section-hint",(row.svr_status||"Unknown SVR status")+" · "+(row.assessment_type||"Unknown assessment")+" · "+row.decision.updated_by+" · "+row.decision.reason),el("p","section-hint",names(row.service_principal_ids,data.choices?.applications||row.entra_candidates||[])||(row.entra_not_applicable?"No Entra app applies":"No linked Entra app")));if(row.evidence_changed)section.append(el("p","section-hint","Evidence changed since review."));root.append(section);}
      if(data.next_offset!==null&&data.next_offset!==undefined){const link=el("a","button button-quiet","View all approvals");link.href="/?"+new URLSearchParams({view:"approvals",workspace:workspace()});root.append(link);}
      if(!data.records.length)root.append(el("p","section-hint","No approved SVR alignments for this asset."));
    }catch(e){root.replaceChildren(el("p","form-error",e.message),button("Retry",()=>{root.replaceChildren();assetPane(root,assetId,api);}));}
  }
  return Object.freeze({mount,unmount,reset,assetPane,payload,filtered,itemHref});
})();
