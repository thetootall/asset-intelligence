"use strict";
(() => {
  const el=(tag,text,cls)=>{const n=document.createElement(tag);if(text!==undefined)n.textContent=text;if(cls)n.className=cls;return n;};
  const button=(text,click,cls='button button-quiet')=>{const b=el('button',text,cls);b.type='button';b.onclick=click;return b;};
  const date=value=>value?new Date(value).toLocaleString():'—';
  async function api(path,body,headers={},method="POST") {
    const response=await fetch(path,{credentials:'same-origin',cache:'no-store',...(body!==undefined?{method,body:JSON.stringify(body)}:{}),headers:{Accept:'application/json',...(body!==undefined?{'Content-Type':'application/json','X-Requested-With':'software-asset-manager'}:{}),...headers}});
    const data=await response.json();if(!response.ok)throw Error(data.error||`Request failed (${response.status})`);return data;
  }
  function dialog(title) {
    const d=el('dialog',undefined,'detail-dialog platform-record-dialog setup-dialog'),head=el('div',undefined,'dialog-header'),heading=el('h2',title),body=el('div',undefined,'dialog-content');
    heading.id=`setup-title-${crypto.randomUUID()}`;d.setAttribute('aria-labelledby',heading.id);
    const close=button('×',()=>d.close(),'icon-button');close.title='Close';close.setAttribute('aria-label','Close');head.append(heading,close);d.append(head,body);document.body.append(d);
    window.SamObjects?.prepareDialog(d);d.addEventListener('close',()=>d.remove(),{once:true});d.showModal();return {d,body};
  }
  function definitions(values) {const dl=el('dl',undefined,'setup-definition');for(const [key,value]of values){dl.append(el('dt',key),el('dd',value??'—'));}return dl;}
  function link(label,url) {const a=el('a',label);a.href=url;return a;}
  function lastSync(source) {
    const values=[source.connection?.last_success_at,source.retained?.live_checkpoint,source.ad_snapshot?.imported_at,source.portfolio_import?.published_at];
    if(source.last_run?.status==='Succeeded')values.push(source.last_run.completed_at);
    return values.filter(v=>v&&Number.isFinite(Date.parse(v))).sort((a,b)=>Date.parse(b)-Date.parse(a))[0];
  }
  function importIsLatest(source) {return Boolean(source.portfolio_import?.published_at)&&lastSync(source)===source.portfolio_import.published_at;}
  window.SamSetup={el,button,api,dialog,date,definitions,link,lastSync};
  const host=document.getElementById('ingestion-setups');if(!host)return;
  let latest=null,busy=false,openedLink=false;
  const tenant=window.SamCollector?.code||'DSUS',scope=`?tenant=${encodeURIComponent(tenant)}`;
  function scheduleText(source) {if(source.mode==='static')return importIsLatest(source)?'Workbook import':'Static JSON import';if(!source.schedule_observed)return 'Schedule unavailable';if(source.cron)return `${source.cron.schedule} UTC${source.cron.suspended?' · Paused':''}`;return source.mode==='scheduled'?'Configured schedule missing in AKS':source.mode==='static'?'Static JSON import':'On demand';}
  function draw() {
    const table=host.querySelector('table'),body=table.tBodies[0],rows=latest.sources||[],key=`setup:${tenant}`;
    const columns=[{key:'source',label:'Source',get:r=>r.label},{key:'mode',label:'Ingestion setup',get:scheduleText},{key:'last',label:'Last sync',get:lastSync},{key:'next',label:'Next sync',get:r=>r.cron?.next_sync_at},{key:'records',label:'Records',type:'number',get:r=>r.record_count},{key:'settings',label:'Settings',sortable:false,filterable:false,get:()=>''}];
    body.replaceChildren();for(const source of window.SamTable?.configure(key,columns,rows,draw)||rows){
      const tr=el('tr'),name=el('td'),mode=el('td'),last=el('td'),next=el('td'),count=el('td'),settings=el('td');
      name.append(link(source.label||source.id,source.id==='ad'?'/ad':window.SamCollector?.explorerUrl(source.id)||`/insights/explorer?source=${encodeURIComponent(source.id)}`));
      mode.append(el('div',scheduleText(source)),el('small',importIsLatest(source)?'Portfolio imported':source.last_run?.status||(source.ad_snapshot?'Initial snapshot retained':'No recent run observed')));
      last.textContent=date(lastSync(source));next.textContent=date(source.cron?.next_sync_at);count.textContent=source.record_count==null?'Unknown':Number(source.record_count).toLocaleString();
      const gear=button('',()=>edit(source),'icon-button setup-gear');gear.title=`Configure ${source.label||source.id}`;gear.setAttribute('aria-label',gear.title);gear.innerHTML='<svg viewBox="0 0 24 24" aria-hidden="true"><path d="m9 3-1 3-3 1-2 4 2 2v4l4 2 3-1 3 1 4-2v-4l2-2-2-4-3-1-1-3Z"/><circle cx="12" cy="12" r="3"/></svg>';settings.append(gear);tr.append(name,mode,last,next,count,settings);body.append(tr);
    }window.SamTable?.attach(table,key);
    document.getElementById('setup-observed').textContent=`${tenant} · Updated ${date(latest.observed_at)} · ${latest.history_window}. Times are local; schedules use UTC.`;
    const message=document.getElementById('setup-message');message.textContent=latest.schedule_error?`AKS schedules could not be observed: ${latest.schedule_error}. Retained evidence remains available.`:'';
  }
  function borrow(node,d,parent) {
    if(!node)return;
    const home=node.parentNode,next=node.nextSibling;parent.append(node);
    d.addEventListener('close',()=>home.insertBefore(node,next?.parentNode===home?next:null),{once:true});
  }
  function sourceTabs(d,body) {
    const tabs=el('div',undefined,'setup-tabs'),panels={};tabs.setAttribute('role','tablist');tabs.setAttribute('aria-label','Source setup sections');body.append(tabs);
    const names=['Connection','Shape','Imports'];
    function select(name,focus=false){for(const label of names){const entry=panels[label];entry.panel.hidden=label!==name;entry.tab.setAttribute('aria-selected',String(label===name));entry.tab.tabIndex=label===name?0:-1;if(label===name&&focus)entry.tab.focus();}}
    names.forEach((name,index)=>{const tab=button(name,()=>select(name),'setup-tab'),panel=el('div',undefined,'setup-tab-panel'),id=`source-tab-${crypto.randomUUID()}`;tab.id=id;panel.id=id+'-panel';tab.setAttribute('role','tab');tab.setAttribute('aria-controls',panel.id);panel.setAttribute('role','tabpanel');panel.setAttribute('aria-labelledby',id);tab.onkeydown=e=>{let n;if(e.key==='ArrowRight')n=(index+1)%names.length;else if(e.key==='ArrowLeft')n=(index+names.length-1)%names.length;else if(e.key==='Home')n=0;else if(e.key==='End')n=names.length-1;else return;e.preventDefault();select(names[n],true);};tabs.append(tab);body.append(panel);panels[name]={tab,panel};});select('Connection');return {connection:panels.Connection.panel,shape:panels.Shape.panel,imports:panels.Imports.panel,select};
  }
  function renderShape(source,panel) {
    const c=source.contract||{},ownership=source.ownership||{};
    if(latest.can_edit_sources && source.id!=='ad')panel.append(button('Edit JSON configuration',()=>editJsonConfiguration(source)));
    if(latest.can_edit_sources && source.static_import)panel.append(button('Edit source definition',()=>editDefinition(source)));
    panel.append(el('h3','Collection shape'),definitions([['Source',source.label||source.id],['Upstream',c.upstream],['Collections',c.collection],['Identity key',c.key],['Contract version',c.contract_version],['Execution phase',c.execution_phase],['Collection mode',c.collection_mode],['Read permission',c.read_permission],['Prerequisites',(c.dependencies||[]).join(', ')||'None']]));
    if(c.shaping)panel.append(el('p',c.shaping));
    for(const endpoint of c.graph_endpoints||[])panel.append(el('p',endpoint,'admin-code'));
    panel.append(el('h3','Table ownership'),el('p',ownership.note||''));const tables=el('ul');for(const name of ownership.tables||[])tables.append(el('li',name,'admin-code'));panel.append(tables);
    const details=el('details'),summary=el('summary','Collection control tables'),control=el('ul');for(const name of ownership.control_tables||[])control.append(el('li',name,'admin-code'));details.append(summary,control);panel.append(details);
    const evidence=el('div',undefined,'setup-actions');if(c.rows)evidence.append(link('View accepted JSON',c.rows));if(c.export)evidence.append(link('Export accepted records',c.export));panel.append(evidence);
  }
  function renderImports(source,d,panel) {
    if(tenant!=='DSUS'){panel.append(el('p','This tenant uses its live collector. Configure its sync in Connection.'));return;}
    if(source.id==='ad'){
      panel.append(el('h3','Classic AD initial snapshot'),el('p',source.ad_snapshot?'An initial snapshot is already retained. This import cannot replace it.':'Choose the normalized JSON produced by Stage-ADInventory.py. The tenant and shape are validated before import.'));
      if(source.ad_snapshot){panel.append(definitions([['Imported',date(source.ad_snapshot.imported_at)],['SHA-256',source.ad_snapshot.sha256]]));return;}
      const form=el('form'),label=el('label','AD snapshot JSON','setup-field'),file=el('input'),status=el('p'),submit=button('Validate and import initial snapshot');file.type='file';file.accept='.json,application/json';file.required=true;label.append(file);submit.type='submit';submit.disabled=!latest.can_import_ad;status.setAttribute('role','status');form.append(label,submit,status);panel.append(form);
      form.onsubmit=async event=>{event.preventDefault();const selected=file.files[0];if(!selected)return;if(selected.size>256*1024*1024){status.textContent='The initial snapshot exceeds 256 MiB.';return;}submit.disabled=true;try{const result=await api('/api/ad/import',JSON.parse(await selected.text()));status.textContent=result.unchanged?'This snapshot is already retained.':'Initial AD snapshot imported.';await refresh();}catch(e){status.textContent=e.message;submit.disabled=false;}};return;
    }
    if(source.id==='sam'){borrow(document.getElementById('portfolio-intake'),d,panel);}
    if(source.static_import){panel.append(el('h3','Initial seed import'),el('p',`Staged file: ${source.static_import.file}`));const status=el('p'),run=button('Import this source',async()=>{run.disabled=true;try{await api('/service/api/ingest',{source_id:source.id});status.textContent='Import requested. View recent ingestion attempts for progress.';await refresh();}catch(e){status.textContent=e.message;run.disabled=false;}});run.disabled=!latest.can_manage||source.connection?.enabled===false||Boolean(source.retained?.live_checkpoint);status.setAttribute('role','status');panel.append(run,status);}
    else if(source.id!=='sam')panel.append(el('p','No initial JSON file is defined. Use Add source to register a staged file for this supported shape.'));
    for(const id of source.id==='sam'?['import-portfolio']:source.id==='it_landscape'?['import-it']:[]){const node=document.getElementById(id)?.parentNode;if(node){const detail=el('details');detail.append(el('summary','Legacy snapshot import'));borrow(node,d,detail);panel.append(detail);}}
  }
  async function editDefinition(source) {
    const {d,body}=dialog('Edit source definition'),status=el('p','Loading source definition…');status.setAttribute('role','status');body.append(status);
    try {
      const catalog=await api('/service/api/source-definitions'),current=catalog.definitions.find(row=>row.definition.id===source.id);
      if(!current)throw Error('Source definition is no longer available. Refresh sources.');
      status.textContent='';const form=el('form'),grid=el('div',undefined,'setup-grid'),fields={};
      for(const [key,title,type] of [['label','Source name','text'],['file','Staged filename','text'],['origin','Origin','text'],['freshness_hours','Freshness threshold (hours)','number'],['sha256','Expected SHA-256 (optional)','text']]) {
        const label=el('label',title),input=el('input');input.type=type;input.value=current.definition[key]??'';input.required=['label','file','freshness_hours'].includes(key);if(type==='number'){input.min='1';input.max='8760';}label.append(input);grid.append(label);fields[key]=input;
      }
      const save=button('Save source',null,'button button-primary');save.type='submit';save.disabled=!catalog.can_edit;form.append(grid,save);body.append(form);
      form.onsubmit=async event=>{event.preventDefault();save.disabled=true;try{
        const definition={...current.definition};for(const [key,input]of Object.entries(fields))definition[key]=key==='freshness_hours'?Number(input.value):key==='sha256'?(input.value.trim()||null):input.value.trim();
        await api(`/service/api/source-definitions/${encodeURIComponent(source.id)}`,{version:current.version,definition},{},'PUT');d.close();await refresh();
      }catch(error){status.textContent=error.message;save.disabled=!catalog.can_edit;}};
    }catch(error){status.textContent=error.message;}
  }
  async function editJsonConfiguration(source) {
    const {d,body}=dialog(`${source.label||source.id} · JSON configuration`),status=el('p','Loading saved profiles…');status.setAttribute('role','status');body.append(status);
    try {
      const path=`/service/api/configuration-profiles/${encodeURIComponent(source.id)}`,catalog=await api(path);
      if(!catalog.sections.length)throw Error('No editable configuration is available for this source.');
      const choice=el('select'),label=el('label','Configuration profile','setup-field'),editor=el('textarea'),preview=el('div'),actions=el('div',undefined,'setup-actions');
      choice.setAttribute('aria-label','Configuration profile');
      editor.rows=22;editor.spellcheck=false;editor.setAttribute('aria-label','Profile JSON');editor.style.width='100%';editor.style.fontFamily='monospace';
      let current,verified=null,generation=0,busy=false;
      const drafts=new Map();
      const save=button('Save reviewed configuration',async()=>{
        if(!verified||busy||verified.generation!==generation)return;
        busy=true;controls();status.textContent='Saving reviewed configuration…';
        try {
          const config=verified.configuration,payload=current.save.field?{version:current.version,[current.save.field]:config}:{...config,version:current.version};
          await api(current.save.route,payload,{},current.save.method);d.close();await refresh();
        }catch(error){verified=null;status.textContent=`${error.message} Your JSON draft is retained. Reload saved profiles before previewing again.`;}
        finally{busy=false;controls();}
      },'button button-primary');
      const check=button('Preview changes',async()=>{
        if(busy)return;busy=true;verified=null;controls();preview.replaceChildren();const revision=generation;
        try {
          const result=await api(path+'/preview',{kind:current.kind,version:current.version,configuration:JSON.parse(editor.value)});
          if(revision!==generation)return;
          preview.append(el('h3','Effective configuration'),el('pre',JSON.stringify(result.configuration,null,2)),el('h3','Changes'));
          if(!result.changes.length)preview.append(el('p','No changes.'));
          for(const change of result.changes)preview.append(el('h4',`${change.operation} ${change.path||'/'}`),el('pre',`Before: ${JSON.stringify(change.before,null,2)}\nAfter: ${JSON.stringify(change.after,null,2)}`));
          if(result.compatibility){preview.append(el('h3',result.compatibility.status),el('p',result.compatibility.note));if(result.compatibility.coverage)preview.append(el('pre',JSON.stringify(result.compatibility.coverage,null,2)));}
          verified={generation:revision,configuration:result.configuration};status.textContent=`Validated against saved version ${current.version}. Review changes before saving. Saving does not start collection.`;
        }catch(error){status.textContent=error.message;}
        finally{busy=false;controls();}
      });
      function controls(){save.disabled=!catalog.can_edit||busy||!verified||verified.generation!==generation;check.disabled=!catalog.can_edit||busy;choice.disabled=busy;editor.readOnly=busy||!catalog.can_edit;reload.disabled=busy;upload.disabled=busy||!catalog.can_edit;}
      function invalidate(){generation++;verified=null;preview.replaceChildren();status.textContent=`Unsaved ${current.kind} draft · saved version ${current.version}. Preview before saving.`;controls();}
      function choose(){if(current)drafts.set(current.kind,editor.value);current=catalog.sections[Number(choice.value)];editor.value=drafts.get(current.kind)??JSON.stringify(current.configuration,null,2);invalidate();}
      for(const [index,profile]of catalog.sections.entries()){const option=el('option',`${profile.kind} · version ${profile.version}`);option.value=String(index);choice.append(option);}
      const reload=button('Reload saved profiles',async()=>{if(busy)return;busy=true;controls();try{const latest=await api(path);catalog.can_edit=latest.can_edit;for(const section of catalog.sections){const fresh=latest.sections.find(s=>s.kind===section.kind);if(fresh)Object.assign(section,fresh);}for(const [index,section]of catalog.sections.entries())choice.options[index].textContent=`${section.kind} · version ${section.version}`;invalidate();status.textContent='Saved revisions reloaded. Your draft is retained; preview it against the latest configuration.';}catch(error){status.textContent=error.message;}finally{busy=false;controls();}});
      const upload=el('input');upload.type='file';upload.accept='.json,application/json';upload.setAttribute('aria-label','Import profile JSON');upload.onchange=async()=>{const file=upload.files[0];if(!file)return;try{if(file.size>768*1024)throw Error('Profile exceeds 768 KiB.');const value=JSON.parse(await file.text());editor.value=JSON.stringify(value,null,2);invalidate();}catch(error){status.textContent=error.message;}finally{upload.value='';}};
      const download=button('Download profile JSON',()=>{try{const value=JSON.parse(editor.value),url=URL.createObjectURL(new Blob([JSON.stringify(value,null,2)+'\n'],{type:'application/json'})),a=el('a');a.href=url;a.download=`${source.id}-${current.kind.replaceAll(' ','-')}-v${current.version}.json`;a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);}catch(error){status.textContent=error.message;}});
      choice.onchange=choose;editor.oninput=invalidate;label.append(choice);actions.append(check,save,reload,download,upload);
      body.append(el('p',catalog.note),label,editor,actions,preview);choose();
    }catch(error){status.textContent=error.message;}
  }
  function addSource() {
    const {d,body}=dialog('Add source'),label=el('label','Source shape','setup-field'),choice=el('select'),content=el('div',undefined,'setup-add-content');choice.setAttribute('aria-label','Source shape');
    for(const source of latest.sources||[]){const option=el('option',`${source.label||source.id} · ${source.contract?.collection||source.id}`);option.value=source.id;choice.append(option);}label.append(choice);body.append(label,content);
    function show(){const source=latest.sources.find(s=>s.id===choice.value);content.replaceChildren();if(!source)return;content.append(el('p',source.contract?.shaping||'Use the supported source shape.'));
      content.append(button('Configure source',()=>{d.close();edit(source);}));
      if(tenant!=='DSUS')return;
      if(source.id==='ad'){content.append(el('p','Classic AD uses a validated initial JSON upload. Open Configure source → Imports.'));return;}
      if(source.static_import){content.append(el('p',`Already defined: ${source.static_import.file}. Open its source settings for shape and imports.`));return;}
      if(['m365','entra_soa','exchange_soa'].includes(source.id)){content.append(el('p','This shape is collected through its configured live connector.'));return;}
      const form=el('form'),grid=el('div',undefined,'setup-grid'),fields={};
      for(const [key,title,value,type]of [['label','Source name',source.label||source.id,'text'],['file','Staged filename','','text'],['origin','Origin / description',source.contract?.upstream||'','text'],['freshness_hours','Freshness threshold (hours)','48','number']]){const item=el('label',title),input=el('input');input.type=type;input.value=value;input.required=key!=='origin';if(type==='number'){input.min='1';input.max='8760';}if(key==='file')input.placeholder='Inventory.json';item.append(input);grid.append(item);fields[key]=input;}
      const result=el('p'),save=button('Define initial source',null,'button button-primary');save.type='submit';save.disabled=!latest.can_edit_sources;result.setAttribute('role','status');form.append(el('h3','Initial JSON / staged input'),el('p','Use a file already present in the collector staging directory. The source shape and file are validated before saving; defining a source does not import it.'),grid,save,result);content.append(form);
      form.onsubmit=async event=>{event.preventDefault();save.disabled=true;try{await api('/service/api/setup-definitions',{id:source.id,kind:source.id,label:fields.label.value.trim(),file:fields.file.value.trim(),origin:fields.origin.value.trim(),freshness_hours:Number(fields.freshness_hours.value),sha256:null});await refresh();d.close();edit(latest.sources.find(s=>s.id===source.id),'Imports');}catch(e){result.textContent=e.message;save.disabled=false;}};
    }choice.onchange=show;show();
    if(tenant==='DSUS'){const legacy=button('Initial seed and legacy imports',()=>{d.close();const view=dialog('Initial seed and legacy imports'),node=document.getElementById('legacy-imports');borrow(node,view.d,view.body);node.open=true;});body.append(el('hr'),legacy);}
  }
  function edit(source,initialTab='Connection') {
    const view=dialog(`${source.label||source.id} · Ingestion setup`),{d}=view,tabs=sourceTabs(d,view.body),body=tabs.connection,form=el('form'),grid=el('div',undefined,'setup-grid'),mode=el('select'),schedule=el('select'),paused=el('input'),message=el('p','', 'setup-message');
    for(const [value,label]of source.live_available?[['manual','On-demand AKS sync'],['scheduled','Scheduled AKS sync']]:[['static','Static JSON import']]){const o=el('option',label);o.value=value;mode.append(o);}mode.value=source.mode;
    for(const [value,label]of [['*/15 * * * *','Every 15 minutes'],['0 * * * *','Hourly at :00 UTC'],['0 6 * * *','Daily at 06:00 UTC']]){const o=el('option',label);o.value=value;schedule.append(o);}
    const current=source.cron?.schedule||source.configured?.schedule;if(current&&!Array.from(schedule.options).some(o=>o.value===current)){const o=el('option',`${current} UTC`);o.value=current;schedule.append(o);}schedule.value=current||'0 6 * * *';
    const scheduleField=el('label','Schedule'),modeField=el('label','Method'),pauseLabel=el('label',undefined,'setup-check');paused.type='checkbox';paused.checked=source.cron?.suspended??source.configured?.suspended??false;pauseLabel.append(paused,el('span','Pause scheduled sync'));modeField.append(mode);scheduleField.append(schedule);grid.append(modeField,scheduleField);
    const update=()=>{scheduleField.hidden=pauseLabel.hidden=mode.value!=='scheduled';};mode.onchange=update;update();
    const contract=source.contract||{},retained=source.retained||{};
    body.append(definitions([['Current status',importIsLatest(source)?'Portfolio imported':source.last_run?.status||retained.status||'No recent run observed'],['Last started',date(source.last_run?.created_at)],['Last successful sync',date(lastSync(source))],['Source data timestamp',date(importIsLatest(source)?source.portfolio_import.workbook_modified_at:retained.source_completed_at)],['Next scheduled',date(source.cron?.next_sync_at)],['Last AKS dispatch',date(source.cron?.last_scheduled_at)],['JSON shape',contract.collection],['Accepted records',source.record_count],['Checkpoint / evidence',retained.collection_mode||retained.collection_status||'See source evidence']]));
    if(source.portfolio_import)body.append(definitions([['Imported workbook',source.portfolio_import.workbook_name],['Workbook imported',date(source.portfolio_import.published_at)],['Assessment',source.portfolio_import.assessment_id]]));
    renderShape(source,tabs.shape);renderImports(source,d,tabs.imports);
    if(['svr','sdhc_guests'].includes(source.id))borrow(document.getElementById('jira-connection-settings'),d,body);
    if(source.id==='ad')body.append(el('p','Classic AD uses a normalized static snapshot. Live LDAP collection is not configured; manage initial data under Imports.'));
    tabs.select(initialTab);
    message.setAttribute('role','status');const save=button('Save setup',null,'button button-primary'),cancel=button('Cancel',()=>d.close());save.type='submit';save.disabled=!latest.can_manage;mode.disabled=schedule.disabled=paused.disabled=!latest.can_manage;
    form.append(grid,pauseLabel,message);const actions=el('div',undefined,'setup-actions');actions.append(save,cancel);form.append(actions);body.append(form);
    form.onsubmit=async event=>{event.preventDefault();save.disabled=true;message.textContent='Saving setup…';try{await api(`/service/api/setup/${encodeURIComponent(source.id)}${scope}`,{version:source.version,mode:mode.value,schedule:mode.value==='scheduled'?schedule.value:null,suspended:paused.checked});d.close();await refresh();}catch(error){message.textContent=error.message;save.disabled=false;}};
  }
  async function refresh() {if(busy)return;busy=true;try{latest=await api(`/service/api/setup${scope}`);draw();document.getElementById('setup-add').disabled=!latest.can_edit_sources;window.dispatchEvent(new CustomEvent('sam-setup-ready',{detail:{canManage:latest.can_manage,tenant}}));if(!openedLink){const id=new URLSearchParams(location.search).get('setup_source'),source=latest.sources.find(s=>s.id===id);if(source){openedLink=true;edit(source);}}}catch(error){document.getElementById('setup-message').textContent=error.message;}finally{busy=false;}}
  window.SamSetup.refresh=refresh;
  document.getElementById('setup-add').onclick=addSource;
  const refreshButton=document.getElementById('setup-refresh'),refreshIcon=document.querySelector('#refresh-status svg');if(refreshIcon)refreshButton.prepend(refreshIcon.cloneNode(true));refreshButton.onclick=refresh;document.getElementById('refresh-status')?.addEventListener('click',refresh);refresh();setInterval(()=>{if(!document.hidden&&!document.getElementById('service-panel-setup').hidden)refresh();},15000);
})();
