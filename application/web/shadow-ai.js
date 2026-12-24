"use strict";
(() => {
  const $=s=>document.querySelector(s), list=v=>Array.isArray(v)?v:[], txt=v=>v===null||v===undefined||v===''?'Unknown':String(v);
  const node=(tag,text,cls)=>{const n=document.createElement(tag);if(text!==undefined)n.textContent=text;if(cls)n.className=cls;return n;};
  const button=(label,fn,cls='button button-quiet')=>{const b=node('button',label,cls);b.type='button';b.onclick=fn;return b;};
  const tabs=[['tree','Org Treeview'],['usage','Usage Heat Map'],['risk','Risk Heat Map'],['mgr','Manager Heat Map'],['sc','Manager Scorecards'],['apps','Apps Table'],['catalog','Defender Catalog']];
  const params=new URLSearchParams(location.search), state={data:null,tab:tabs.some(t=>t[0]===params.get('tab'))?params.get('tab'):'tree',page:1,rows:[],columns:[],loading:false,saving:false};
  const unique=rows=>new Set(rows.map(r=>r.organization?.user_id).filter(Boolean)).size;
  const fullChain=u=>list(u.management_chain).length?u.management_chain:[u.manager||'Unassigned manager'];
  const statuses=app=>list(app.defender_statuses);
  const categoryNames={generativeAi:'Generative AI',aiModelProvider:'AI model providers',mcpServer:'MCP servers',clientAiApp:'Client AI apps'};
  const categoryLabel=id=>categoryNames[id]||String(id).replace(/([a-z])([A-Z])/g,'$1 $2').replace(/^./,c=>c.toUpperCase());
  const appCategories=app=>list(app.categories).length?app.categories:[app.category].filter(Boolean);
  function badges(app){const wrap=node('span',undefined,'shadow-badges');for(const status of statuses(app)){const badge=node('span',status,'shadow-badge');badge.dataset.status=status;badge.title='Defender tag';wrap.append(badge);}if(!statuses(app).length)wrap.append(node('span','Not tagged'));return wrap;}
  function scoped(){
    const q=$('#search').value.toLowerCase(),bu=$('#business').value,mgr=$('#manager').value,match=$('#match').value;
    const apps=list(state.data.apps).filter(a=>(!params.get('app')||a.id===params.get('app'))&&(!match||a.entra_match===match)&&(!params.get('entra')||list(a.entra_applications).some(e=>e.id===params.get('entra'))));
    const ids=new Set(apps.map(a=>a.id));
    const observations=list(state.data.observations).filter(r=>ids.has(r.app_id)&&(!params.get('user')||r.organization.user_id===params.get('user'))&&(!bu||r.organization.business_unit===bu)&&(!mgr||fullChain(r.organization).includes(mgr))&&(!q||[r.application,r.reported_identity,...Object.values(r.organization).flat()].join(' ').toLowerCase().includes(q)));
    const visible=new Set(observations.map(r=>r.app_id));
    return {observations,apps:apps.filter(a=>(!params.get('user')||visible.has(a.id))&&(!q&&!bu&&!mgr||visible.has(a.id)||(!bu&&!mgr&&[a.name,...a.domains].join(' ').toLowerCase().includes(q))))};
  }
  function selectTab(id){state.tab=id;state.page=1;const url=new URL(location.href);url.searchParams.set('tab',id);history.replaceState(null,'',url);render();}
  tabs.forEach(([id,label])=>{const b=button(label,()=>selectTab(id),'portfolio-tab');b.id=`tab-${id}`;b.setAttribute('role','tab');b.setAttribute('aria-controls','report');b.dataset.tab=id;$('#shadow-tabs').append(b);});
  $('#shadow-tabs').addEventListener('keydown',e=>{const buttons=[...$('#shadow-tabs').querySelectorAll('button')],i=buttons.indexOf(e.target);if(i<0||!['ArrowLeft','ArrowRight','Home','End'].includes(e.key))return;e.preventDefault();const next=e.key==='Home'?0:e.key==='End'?buttons.length-1:(i+(e.key==='ArrowRight'?1:-1)+buttons.length)%buttons.length;buttons[next].click();buttons[next].focus();});
  const column=(key,label,get=r=>r[key],type='text')=>({key,label,get,type});
  const riskColors=['#b91c1c','#c2410c','#f97316','#f59e0b','#facc15','#d4d83b','#a3c847','#65a30d','#4d7c0f','#15803d'];
  function colorRisk(cell,score){
    const known=Number.isInteger(score)&&score>=0&&score<=10,index=Math.max(1,score)-1;
    cell.className='shadow-risk';
    cell.style.setProperty('--risk-color',known?riskColors[index]:'#e5e7eb');
    cell.style.setProperty('--risk-text',known&&(score<=2||score>=9)?'#ffffff':'#1c1917');
    cell.title=known?`Defender score ${score} · fixed scale: 1 red, 10 green`:'Unknown risk score or no observation';
  }
  function csv(){const cell=v=>{let s=txt(v);if(/^[=+@\-\t\r]/.test(s))s="'"+s;return '"'+s.replaceAll('"','""')+'"';};const content=[state.columns.map(c=>cell(c.label)).join(','),...state.rows.map(r=>state.columns.map(c=>cell(c.get(r))).join(','))].join('\r\n');const link=node('a');link.href=URL.createObjectURL(new Blob(['\ufeff'+content],{type:'text/csv;charset=utf-8'}));link.download=`${window.samTenant||'DSUS'}-shadow-ai-${state.tab}.csv`;link.click();setTimeout(()=>URL.revokeObjectURL(link.href),0);}
  function table(host,rows,columns,key=state.tab,heat=null){
    const tableKey=`shadow:${window.samTenant||'DSUS'}:${key}`;
    const filtered=window.SamTable.configure(tableKey,columns,rows,()=>{state.page=1;render();});state.rows=filtered;state.columns=columns;
    const capped=key==='catalog',toolbar=node('div',undefined,'shadow-toolbar');toolbar.append(node('span',capped?`Showing ${Math.min(100,filtered.length)} of ${filtered.length.toLocaleString()} matching apps · First 100 in the current sort order. Type a name or domain to narrow results.`:`${filtered.length.toLocaleString()} rows · filters apply before pagination`),button(capped?'Export all filtered CSV':'Export filtered CSV',csv));host.append(toolbar);
    const wrapper=node('div',undefined,'table-scroll'),grid=node('table',undefined,'shadow-table');grid.setAttribute('data-table-manual','');const head=node('thead'),tr=node('tr');columns.forEach(c=>tr.append(node('th',c.label)));head.append(tr);grid.append(head);
    const pages=Math.max(1,Math.ceil(filtered.length/25));state.page=Math.min(state.page,pages);const body=node('tbody');
    for(const r of (capped?filtered.slice(0,100):filtered.slice((state.page-1)*25,state.page*25))){const line=node('tr');for(const c of columns){const td=node('td');if(c.render)td.append(c.render(r));else if(c.key==='defender_statuses')td.append(badges(r));else if(c.key==='name'&&r.id)td.append(button(txt(c.get(r)),()=>details(r.id),'text-button'));else td.textContent=txt(c.get(r));if(heat&&(c.key===heat.key||heat.keys?.includes(c.key))){if(heat.risk)colorRisk(td,c.get(r));else if(typeof c.get(r)==='number'){td.className='shadow-heat';td.style.setProperty('--heat',`${Math.min(65,Math.max(0,c.get(r)/heat.max*65))}%`);}}line.append(td);}body.append(line);}grid.append(body);wrapper.append(grid);host.append(wrapper);window.SamTable.attach(grid,tableKey);
    if(!filtered.length)host.append(node('p','No matching evidence. Adjust or clear the filters.','shadow-empty'));
    if(capped)return;
    const pager=node('nav',undefined,'shadow-pager');pager.setAttribute('aria-label','Report pages');const prev=button('Previous',()=>{state.page--;render();}),next=button('Next',()=>{state.page++;render();});prev.disabled=state.page===1;next.disabled=state.page===pages;pager.append(prev,node('span',`Page ${state.page} of ${pages}`),next);host.append(pager);
  }
  function groups(observations,by){const map=new Map();for(const r of observations){const group=txt(r.organization[by]),k=JSON.stringify([group,r.app_id]);if(!map.has(k))map.set(k,{group,application:r.application,id:r.app_id,rows:[]});map.get(k).rows.push(r);}return [...map.values()].map(g=>({...g,users:unique(g.rows),unresolved:g.rows.filter(r=>!r.organization.user_id).length,endpoint:new Set(g.rows.flatMap(r=>r.endpoint.map(e=>e.DeviceId))).size}));}
  function heatmap(host,observations,apps){
    const risk=state.tab==='risk',manager=state.tab==='mgr',cells=groups(observations,manager?'manager':'business_unit'),map=new Map();
    for(const cell of cells){if(!map.has(cell.group))map.set(cell.group,{group:cell.group,cells:new Map()});map.get(cell.group).cells.set(cell.id,cell);}
    const rows=[...map.values()],columns=[column('group',manager?'Manager':'Business line'),...apps.map(a=>column('app:'+a.id,a.name,row=>{const cell=row.cells.get(a.id);return risk?(cell&&a.risk_score!=null?a.risk_score:null):(cell?.users||0);},'number'))];
    host.append(node('p',risk?'Defender scores by business line and application: 1 red (high risk), 10 green (safest), with a fixed scale across filters. Unknown scores and missing observations are gray. Endpoint exposure is shown separately in scorecards and app details.':'Unique matched directory users by organization and application. Zero means no matched user observation in this evidence window; it does not prove absence of use.','shadow-note'));
    if(risk){const legend=node('div',undefined,'shadow-risk-legend');legend.setAttribute('aria-label','Defender score colors');for(const score of [1,2,3,4,5,6,7,8,9,10,null]){const chip=node('span',score===null?'Unknown':String(score));colorRisk(chip,score);legend.append(chip);}host.append(legend);}
    table(host,rows,columns,state.tab,{keys:columns.slice(1).map(c=>c.key),max:risk?10:Math.max(1,...cells.map(c=>c.users)),risk});
  }
  function tree(host,observations){
    const root={children:new Map(),users:new Set(),active:new Set()};const active=new Set(observations.map(r=>r.organization.user_id).filter(Boolean));
    const bu=$('#business').value,mgr=$('#manager').value;
    for(const u of list(state.data.directory).filter(u=>(!bu||u.business_unit===bu)&&(!mgr||fullChain(u).includes(mgr)))){let current=root;for(const name of fullChain(u)){if(!current.children.has(name))current.children.set(name,{children:new Map(),users:new Set(),active:new Set()});current=current.children.get(name);current.users.add(u.user_id);if(active.has(u.user_id))current.active.add(u.user_id);}}
    const draw=(parent,data,depth=0)=>{for(const [name,g] of data.children){const d=node('details');d.open=depth<1;const summary=node('summary',`${name} · ${g.active.size} linked staff / ${g.users.size} directory staff`);d.append(summary,button('Filter manager',()=>{$('#manager').value=name;state.page=1;render();},'text-button'));draw(d,g,depth+1);parent.append(d);}};
    const wrap=node('div',undefined,'shadow-tree');draw(wrap,root);host.append(wrap);if(!root.children.size)host.append(node('p','No directory staff match this organizational scope.','shadow-empty'));
    host.append(node('p','Management chain and cost centers use the existing accepted directory shaping. Staff without observed activity are not proven non-users.','shadow-note'));
  }
  function render(){
    if(!state.data)return;const {apps,observations}=scoped(),host=$('#report');host.replaceChildren();host.setAttribute('aria-busy','false');host.setAttribute('aria-labelledby',`tab-${state.tab}`);
    for(const b of $('#shadow-tabs').querySelectorAll('button')){const on=b.dataset.tab===state.tab;b.classList.toggle('active',on);b.setAttribute('aria-selected',String(on));b.tabIndex=on?0:-1;}
    if(params.get('user')&&state.tab!=='catalog'){const person=list(state.data.directory).find(u=>u.user_id===params.get('user'));host.append(node('p',`User scope: ${txt(person?.display_name||params.get('user'))}. Clear filters to show all users.`,'shadow-note'));}
    $('#business').disabled=$('#manager').disabled=state.tab==='catalog';$('#search').placeholder=state.tab==='catalog'?'Type an app name or domain…':'Application, person, manager, or cost center';
    const collected=state.data.status!=='Not collected';
    const metrics=[['Apps with user evidence',collected?apps.length:'—'],['Matched staff and device associations',collected?unique(observations):'—'],['Endpoint devices',collected?new Set(observations.flatMap(r=>r.endpoint.map(e=>e.DeviceId))).size:'—'],['Unresolved identities',collected?observations.filter(r=>!r.organization.user_id).length:'—']];
    $('#metrics').replaceChildren(...metrics.map(([label,value])=>{const card=node('article',undefined,'metric');card.append(node('div',label,'metric-label'),node('div',String(value),'metric-value'));return card;}));
    if(state.tab==='catalog'){catalog(host);return;}
    if(!collected){host.append(node('h2','Security evidence has not been collected'),node('p','Select Shadow AI in Collection Service after configuring Defender read permissions. Existing Entra data remains available.'));return;}
    if(state.tab==='tree'){tree(host,observations);return;}
    if(state.tab==='apps'){table(host,apps,[column('name','Application',r=>r.name),column('inventory_category','Inventory category'),column('category','AI category'),column('risk_score','Defender score · 10 safest',r=>r.risk_score,'number'),column('defender_statuses','Defender tags',r=>statuses(r).join(', ')||'Not tagged'),column('users','Matched staff · selected scope',r=>unique(observations.filter(o=>o.app_id===r.id)),'number'),column('entra_match','Entra connection'),column('domains','Domains',r=>r.domains.join(', ')),column('streams','Discovery streams',r=>r.streams.length,'number')]);return;}
    if(state.tab==='sc'){
      const names=[...new Set(list(state.data.directory).map(u=>u.manager||'Unassigned manager'))];
      const rows=names.map(manager=>{const directory=state.data.directory.filter(u=>(u.manager||'Unassigned manager')===manager&&(!$('#business').value||u.business_unit===$('#business').value)&&(!$('#manager').value||fullChain(u).includes($('#manager').value)));const ids=new Set(directory.map(u=>u.user_id)),used=observations.filter(r=>ids.has(r.organization.user_id));return {manager,staff:directory.length,users:unique(used),apps:new Set(used.map(r=>r.app_id)).size,adoption:directory.length?Math.round(unique(used)/directory.length*100):null,exposed:unique(used.filter(r=>r.endpoint.some(e=>e.ExposureLevel==='High')))};}).filter(r=>r.staff>0);
      table(host,rows,[column('manager','Manager'),column('staff','Directory staff',undefined,'number'),column('users','Linked staff',undefined,'number'),column('adoption','Linked staff %',undefined,'number'),column('apps','observed applications',undefined,'number'),column('exposed','Users on high-exposure devices',undefined,'number')]);return;
    }
    heatmap(host,observations,apps);
  }
  function collectionLink(label='Open Collection Service'){
    const a=node('a',label,'button button-quiet');a.dataset.tenantSwitch='true';
    a.href='/service?'+new URLSearchParams({tenant:window.samTenant||'DSUS',workspace:'DSUS',source:'shadow_ai'});return a;
  }
  async function saveSelection(ids,categories){
    if(state.saving||!state.data?.can_select)return false;
    const saved=state.data.selection||{version:0,app_ids:[],categories:[]};
    state.saving=true;$('#load-error').hidden=true;render();
    try{
      const response=await fetch('/api/shadow-ai/selection',{method:'PUT',signal:AbortSignal.timeout(45000),headers:{'Content-Type':'application/json','X-Requested-With':'software-asset-manager'},body:JSON.stringify({version:saved.version,app_ids:[...ids].sort(),categories:[...categories].sort()})});
      const result=await response.json();if(!response.ok)throw Error(result.error||`Selection could not be saved (${response.status}).`);
      state.data.selection=result;await load();return true;
    }catch(error){$('#load-error').textContent=error.message;$('#load-error').hidden=false;return false;}
    finally{state.saving=false;render();}
  }
  function changeSelection(id,include){
    const ids=new Set(list(state.data.selection?.app_ids));if(include)ids.add(id);else ids.delete(id);
    return saveSelection(ids,list(state.data.selection?.categories));
  }
  function categoryControls(host,all){
    const section=node('section',undefined,'shadow-category-panel');section.setAttribute('aria-label','Categories to sync');
    section.append(node('h3','Categories to sync'),node('p','The four default AI categories are always checked. Select other categories to include all of their apps on future runs. You can also choose individual apps below.','shadow-note'));
    const defaults=list(state.data.default_categories).length?state.data.default_categories:Object.keys(categoryNames),selected=new Set(list(state.data.selection?.categories));
    const categories=[...defaults,...[...new Set([...all.flatMap(appCategories),...selected])].filter(c=>!defaults.includes(c)).sort((a,b)=>categoryLabel(a).localeCompare(categoryLabel(b)))];
    const grid=node('div',undefined,'shadow-category-grid');
    for(const category of categories){const automatic=defaults.includes(category),label=node('label',undefined,'shadow-category-choice'),input=node('input');input.type='checkbox';input.value=category;input.checked=automatic||selected.has(category);input.disabled=automatic||!state.data.can_select||state.saving;input.setAttribute('aria-label',categoryLabel(category));
      input.addEventListener('change',()=>{const next=new Set(list(state.data.selection?.categories));if(input.checked)next.add(category);else next.delete(category);saveSelection(list(state.data.selection?.app_ids),next);});
      const count=all.filter(a=>appCategories(a).includes(category)).length;
      label.append(input,node('span',`${categoryLabel(category)}${automatic?' · Default':''} · ${count} discovered apps`));grid.append(label);
    }
    section.append(grid);host.append(section);
  }
  function syncPopup(id){
    const app=list(state.data.catalog).find(a=>a.id===id);if(!app)return;
    const body=$('#evidence-body'),dialog=$('#evidence-dialog');body.replaceChildren();$('#evidence-title').textContent='Sync app data';
    body.append(node('h3',app.name),node('p',`Categories: ${appCategories(app).map(categoryLabel).join(', ')}`),node('p',`Domains: ${list(app.domains).join(', ')||'Not reported'}`),node('p',`User evidence: ${app.evidence_status||'Unknown'}.`),badges(app));
    const locked=app.automatic||app.category_selected,choice=node('input'),label=node('label',undefined,'shadow-sync-choice');choice.type='checkbox';choice.checked=!!app.selected;choice.disabled=locked||!state.data.can_select;choice.setAttribute('aria-label','Sync this app on the next run');label.append(choice,node('span','Sync this app on the next run'));body.append(label);
    if(app.automatic)body.append(node('p','Checked automatically because this app is in one of the four default AI categories.','shadow-note'));
    else if(app.category_selected)body.append(node('p','Checked because its category is selected. Change Categories to sync to remove the category; individual app selections are kept separately.','shadow-note'));
    body.append(node('p','This saves your choice for the next Shadow AI run. Start Defender for Cloud Apps and Defender for Endpoint in Collection Service. Each has separate progress and retry controls.','shadow-note'));
    const error=node('p',undefined,'notice error-notice');error.hidden=true;error.setAttribute('role','alert');body.append(error);
    const save=button(app.selected?'Save sync selection':'Sync app data',async()=>{save.disabled=true;choice.disabled=true;error.hidden=true;const ok=await changeSelection(id,choice.checked);if(ok)dialog.close();else{error.textContent=$('#load-error').textContent;error.hidden=false;choice.disabled=locked||!state.data?.can_select;save.disabled=choice.disabled||choice.checked===!!app.selected;}},'button');
    save.disabled=true;choice.addEventListener('change',()=>{save.disabled=choice.disabled||choice.checked===!!app.selected;save.textContent=choice.checked?'Sync app data':'Stop syncing app';});
    const actions=node('div',undefined,'shadow-toolbar');actions.append(save,collectionLink(),button('View collected evidence',()=>details(id)));body.append(actions);if(!dialog.open)dialog.showModal();
  }
  function catalog(host){
    const all=list(state.data.catalog),saved=list(state.data.selection?.app_ids),q=$('#search').value.toLowerCase(),match=$('#match').value;
    host.append(node('h2','Defender-discovered application catalog'),node('p','Browse all discovered categories. The four AI categories are included automatically. Include additional apps to collect their users, matching Endpoint activity, and Entra sign-in evidence on the next Shadow AI run.','shadow-note'));
    categoryControls(host,all);
    const controls=node('div',undefined,'shadow-toolbar');controls.append(collectionLink(),node('span',`${saved.length} individual apps and ${list(state.data.selection?.categories).length} additional categories saved · Selection version ${state.data.selection?.version||0}${state.saving?' · Saving…':''}`));host.append(controls);
    if(!state.data.catalog_complete)host.append(node('p','The full Defender catalog has not been collected yet. Run Shadow AI in Collection Service to discover every category. Any older AI-only evidence remains available.','notice'));
    host.append(node('p','Saving a selection does not start a collection. Collection Service shows prerequisites and progress and requires an administrator to start. Failed refreshes retain accepted evidence. Removing an app takes effect after the next successful run.','shadow-note'));
    if(!state.data.can_select)host.append(node('p','Editing selections requires portfolio write access. You can still browse the catalog.','shadow-note'));
    const missing=saved.filter(id=>!all.some(a=>a.id===id));
    for(const id of missing){const item=node('p',`Saved app ${id} is absent from the latest discovery. `);if(state.data.can_select){const remove=button('Remove selection',()=>changeSelection(id,false));remove.disabled=state.saving;item.append(remove);}host.append(item);}
    const rows=all.filter(a=>(!match||a.entra_match===match)&&(!q||[a.name,...appCategories(a),...appCategories(a).map(categoryLabel),a.inventory_category,...list(a.domains),...list(a.tags)].join(' ').toLowerCase().includes(q))).sort((a,b)=>String(a.name).localeCompare(String(b.name))||String(a.id).localeCompare(String(b.id)));
    const action=column('selected','Sync app data',r=>r.selected,'boolean');
    action.render=r=>{const wrap=node('span',undefined,'shadow-sync-state'),check=node('input');check.type='checkbox';check.checked=!!r.selected;check.disabled=true;check.setAttribute('aria-label',`Sync ${r.name}${r.automatic?' (default AI category)':''}`);wrap.append(check,node('span',r.automatic?'Default AI':r.category_selected?'Selected category':r.selected?'Selected':'Not selected'));wrap.append(button('Sync settings',()=>syncPopup(r.id)));return wrap;};
    table(host,rows,[column('name','Application'),column('category','Defender category',r=>appCategories(r).map(categoryLabel).join(', ')),column('inventory_category','Inventory category'),column('risk_score','Defender score · 10 safest',r=>r.risk_score,'number'),column('defender_statuses','Defender tags',r=>statuses(r).join(', ')||'Not tagged'),column('evidence_status','User evidence'),column('users','Matched staff · collected evidence',r=>r.users,'number'),column('domains','Domains',r=>list(r.domains).join(', ')),action],'catalog');
  }
  async function endpointDetails(person,host,page=1){
    host.replaceChildren(node('p','Loading endpoint evidence…'));
    try {
      if(!person.evidence_key||!state.data.evidence_revision)throw Error('Refresh the report to load paged evidence.');
      const query=new URLSearchParams({view:'endpoint',evidence_key:person.evidence_key,revision:state.data.evidence_revision,page:String(page)});
      const response=await fetch('/api/shadow-ai?'+query,{signal:AbortSignal.timeout(90000),headers:{Accept:'application/json'}});
      const result=await response.json();if(!response.ok)throw Error(result.error||`Endpoint evidence failed (${response.status}).`);
      host.replaceChildren(node('p',`${result.total} endpoint summaries · Page ${page} of ${Math.max(1,Math.ceil(result.total/25))}`));
      for(const row of list(result.rows)){const item=node('details');item.append(node('summary',`${txt(row.DeviceName||row.DeviceId)} · ${txt(row.Domain)} · ${txt(row.LastSeen)}`),node('pre',JSON.stringify(row,null,2)));host.append(item);}
      const pager=node('nav',undefined,'shadow-pager'),previous=button('Previous evidence',()=>endpointDetails(person,host,page-1)),next=button('Next evidence',()=>endpointDetails(person,host,page+1));
      previous.disabled=page===1;next.disabled=page*25>=result.total;pager.append(previous,next);host.append(pager);
    } catch(error){host.replaceChildren(node('p',error.message,'notice error-notice'),button('Retry evidence',()=>endpointDetails(person,host,page)));}
  }
  function details(id){
    const app={...list(state.data.catalog).find(a=>a.id===id),...list(state.data.apps).find(a=>a.id===id)};
    window.SamShadowDetails.open(app,{status:state.data.status,tenant:state.data.tenant_id,badges,endpointDetails,people:(state.tab==='catalog'?list(state.data.observations):scoped().observations).filter(r=>r.app_id===id)});
  }
  let openedLink=false;
  async function load(){if(state.loading)return;state.loading=true;$('#refresh').disabled=true;$('#load-error').hidden=true;$('#status').textContent='Loading accepted evidence…';$('#report').setAttribute('aria-busy','true');try{const response=await fetch('/api/shadow-ai?view=summary',{signal:AbortSignal.timeout(90000),headers:{Accept:'application/json'}});if(!response.ok)throw Error(`Security evidence request failed (${response.status}).`);$('#status').textContent='Receiving report summary…';state.data=await response.json();if(state.data.summary_schema_version===1){const people=new Map(list(state.data.directory).map(u=>[u.user_id,u])),apps=new Map(list(state.data.apps).map(a=>[a.id,a.name]));for(let i=0;i<state.data.observations.length;i++){let row=state.data.observations[i];if(Array.isArray(row)){const values=row;row={};state.data.observation_columns.forEach((key,index)=>{row[key]=values[index];});state.data.observations[i]=row;}row.endpoint=list(row.endpoint).map(e=>Array.isArray(e)?{DeviceId:e[0],ExposureLevel:e[1],ObservationCount:e[2]}:e);row.organization=people.get(row.organization_id)||state.data.unknown_organization;row.application=apps.get(row.app_id)||'Unknown';}}$('#coverage').textContent=state.data.coverage+(state.data.endpoint_window_start?` Endpoint window: ${state.data.endpoint_window_start} — ${state.data.endpoint_window_end}.${state.data.endpoint_scope_current===false?' Retained Endpoint evidence; refresh pending.':''}`:'')+(state.data.authentication_window?` Authentication window: ${state.data.authentication_window.start} — ${state.data.authentication_window.end}.`:' Authentication coverage unavailable.');$('#status').textContent=state.data.status==='Not collected'?'Not collected':`${state.data.status} · Observed ${txt(state.data.window_start)} — ${txt(state.data.window_end)} · Collected ${txt(state.data.observed_at)}`;$('#sources').replaceChildren(...list(state.data.sources).map(s=>node('p',`${s.id} · ${txt(s.collected_at)}${s.last_error?' · '+s.last_error:''}`,'shadow-sources')));for(const [selector,key] of [['#business','business_unit'],['#manager','manager']]){const select=$(selector),old=select.value;const values=[...new Set(state.data.directory.flatMap(u=>key==='manager'?fullChain(u):[u[key]]).filter(Boolean))].sort();select.replaceChildren(new Option(selector==='#business'?'All business lines':'All managers',''),...values.map(v=>new Option(v,v)));select.value=values.includes(old)?old:'';}render();if(!openedLink&&params.get('app')&&(scoped().apps.some(a=>a.id===params.get('app'))||(!params.get('user')&&list(state.data.catalog).some(a=>a.id===params.get('app'))))){openedLink=true;details(params.get('app'));}}catch(e){state.data=null;$('#metrics').replaceChildren();$('#report').replaceChildren();$('#report').setAttribute('aria-busy','false');$('#status').textContent='Security evidence unavailable';$('#load-error').textContent=e.name==='TimeoutError'?'Security evidence timed out. Refresh to retry.':e.message;$('#load-error').hidden=false;}finally{state.loading=false;$('#refresh').disabled=false;}}
  $('#refresh').onclick=load;$('#close-evidence').onclick=()=>$('#evidence-dialog').close();for(const id of ['search','business','manager','match'])$('#'+id).addEventListener(id==='search'?'input':'change',()=>{state.page=1;render();});$('#clear').onclick=()=>{for(const id of ['search','business','manager','match'])$('#'+id).value='';for(const key of ['entra','app','user'])params.delete(key);const url=new URL(location.href);for(const key of ['entra','app','user'])url.searchParams.delete(key);history.replaceState(null,'',url);state.page=1;render();};load();
})();
