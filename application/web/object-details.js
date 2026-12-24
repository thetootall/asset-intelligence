"use strict";
// Shared platform record details. Viewing never starts collection or changes evidence.
window.SamObjects = (() => {
  const list=value=>Array.isArray(value)?value:[];
  const text=value=>value===null||value===undefined||value===''?'Not recorded':typeof value==='object'?JSON.stringify(value):String(value);
  const el=(tag,cls,value)=>{const n=document.createElement(tag);if(cls)n.className=cls;if(value!==undefined)n.textContent=text(value);return n;};
  const add=(parent,...children)=>{children.filter(Boolean).forEach(c=>parent.append(c));return parent;};
  const uuid=value=>/^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(value||'');
  function reference(input){
    const ref={type:input.type,id:input.id||'',lookup:input.lookup||'',tenant:input.tenant||'',workspace:input.workspace||window.samTenant||'DSUS'};
    if(input.tab==='applications')ref.tab='applications';
    if(!['user','group','application','package','business-unit'].includes(ref.type)||(!uuid(ref.tenant)&&ref.tenant.toUpperCase()!==ref.workspace.toUpperCase()))return null;
    if(ref.type==='business-unit'?!ref.id:!uuid(ref.id)&&!(ref.type==='user'&&ref.lookup))return null;
    return ref;
  }
  function url(input){const ref=reference(input);return ref?'/objects?'+new URLSearchParams(ref):null;}
  function entra(ref){return window.EntraLinks?.href(ref.type,ref.id,ref.tenant)||null;}
  function icon(ref){
    const href=entra(ref);if(!href)return null;
    const a=el('a','entra-object-icon');a.href=href;a.target='_blank';a.rel='noopener noreferrer';a.dataset.platformWindow='true';a.title='Open in Microsoft Entra (new window)';a.setAttribute('aria-label',a.title);
    const img=el('img');img.src='/service/assets/entra-icon.svg';img.alt='';img.width=18;img.height=18;a.append(img);return a;
  }
  function link(input,label){
    if(input.selfProfile)return el('span','',label);
    const ref=reference(input),href=url(input);if(!href)return el('span','',label);
    const a=el('a','platform-object-name',label);a.href=href;
    return add(el('span','platform-object-link'),icon(ref),a);
  }
  const actionIcon=(node,label,path)=>{node.title=label;node.setAttribute('aria-label',label);node.innerHTML=`<svg viewBox="0 0 24 24" aria-hidden="true"><path d="${path}"/></svg>`;return node;};
  function newWindow(ref){const a=el('a','icon-button record-action');a.href=url(ref);a.target='_blank';a.rel='noopener noreferrer';a.dataset.platformWindow='true';return actionIcon(a,'Open in new window','M14 3h7v7M21 3l-9 9M10 3H3v18h18v-7');}
  function exportRows(data){
    const rows=[],sections={groups:'Groups',devices:'Devices',m365:'M365',assigned_licenses:'M365',authority_observations:'Authority',applications:'Applications',owned_portfolio:'Applications',shadow_ai:'Applications',activity:'Logins',login_activity:'Logins',login_activity_truncated:'Logins'};
    function visit(value,path,section){
      if(value&&typeof value==='object'&&Object.keys(value).length){for(const [key,item] of Object.entries(value))visit(item,path?`${path}.${key}`:key,section);}
      else rows.push([section,path,Array.isArray(value)?'None':value===null||value===undefined?'Not recorded':typeof value==='object'?JSON.stringify(value):String(value)]);
    }
    for(const [key,value] of Object.entries(data))visit(value,key,sections[key]||'Summary');
    return rows;
  }
  function recordActions(ref,getData){
    const host=el('div','record-actions'),copy=el('button','icon-button record-action'),csv=el('button','icon-button record-action'),pdf=el('button','icon-button record-action'),status=el('span','record-action-status');status.setAttribute('role','status');
    for(const b of [copy,csv,pdf])b.type='button';
    actionIcon(copy,'Copy deep link','M10 13a5 5 0 0 0 7 0l3-3a5 5 0 0 0-7-7l-2 2M14 11a5 5 0 0 0-7 0l-3 3a5 5 0 0 0 7 7l2-2');
    window.SamTable?.reportAction(csv,'csv');window.SamTable?.reportAction(pdf,'pdf');
    for(const [b,label] of [[csv,'Export all tabs to CSV'],[pdf,'Export all tabs to PDF']]){b.title=label;b.setAttribute('aria-label',label);b.disabled=true;}
    copy.onclick=async()=>{try{await navigator.clipboard.writeText(new URL(url(ref),location.href).href);status.textContent='Link copied';}catch{status.textContent='Unable to copy the link. Use Open in new window to copy it from the address bar.';}};
    csv.onclick=()=>{const data=getData();if(!data)return;const quote=v=>'"'+String(v).replace(/^[\s]*[=+@\-\t\r]/,"'$&").replaceAll('"','""')+'"';const rows=[['Tab','Field','Value'],...exportRows(data)];const blob=new Blob(['\ufeff'+rows.map(row=>row.map(quote).join(',')).join('\r\n')],{type:'text/csv;charset=utf-8'}),href=URL.createObjectURL(blob),a=el('a');a.href=href;a.download=window.SamTable.reportFilename(data.display_name||data.name||ref.id,'all-tabs','csv');a.click();window.setTimeout(()=>URL.revokeObjectURL(href),1000);};
    pdf.onclick=async()=>{const data=getData();if(!data)return;pdf.disabled=true;try{await window.SamTable.printReport({title:data.display_name||data.name||ref.id,context:`${ref.workspace} · All tab data in the collected record, including hidden tabs. Retained coverage and truncation flags are included; this is not an export of unrequested history.`,headings:['Tab','Field','Value'],rows:exportRows(data)});}catch(error){status.textContent=error.message;}finally{pdf.disabled=false;}};
    host.append(newWindow(ref),copy,csv,pdf,status);return {element:host,ready:()=>{csv.disabled=pdf.disabled=false;}};
  }
  function storageValue(name,value){
    const isBytes=/byte/i.test(name)&&/(storage|size|quota|capacity)/i.test(name),n=value===null||value===undefined||String(value).trim()===''?NaN:Number(value);
    if(!isBytes||!Number.isFinite(n)||n<0)return null;
    return {display:`${new Intl.NumberFormat(undefined,{maximumSignificantDigits:4}).format(n/1e9)} GB`,bytes:`${new Intl.NumberFormat(undefined,{maximumFractionDigits:0}).format(n)} bytes`};
  }
  function fields(values){const dl=el('dl','platform-fields');for(const [key,value] of values){dl.append(el('dt','',key),add(el('dd'),value?.nodeType?value:el('span','',text(value))));}return dl;}
  function table(host,key,rows,columns){
    let page=0;
    const draw=()=>{
      host.replaceChildren();const filtered=window.SamTable?.configure(key,columns,rows,()=>{page=0;draw();})||rows;
      page=Math.min(page,Math.max(0,Math.ceil(filtered.length/25)-1));
      const grid=el('table'),head=el('thead'),tr=el('tr'),body=el('tbody'),wrap=el('div','table-scroll');grid.dataset.tableManual='';
      columns.forEach(c=>tr.append(el('th','',c.label)));head.append(tr);grid.append(head,body);wrap.append(grid);host.append(wrap);
      for(const row of filtered.slice(page*25,(page+1)*25)){const line=el('tr');columns.forEach(c=>line.append(add(el('td'),c.render?c.render(row):el('span','',text(c.get(row))))));body.append(line);}
      window.SamTable?.attach(grid,key);
      if(!filtered.length)host.append(el('p','small-label','No matching collected records.'));
      const nav=el('div','migration-pagination'),prev=el('button','button button-quiet','Previous'),next=el('button','button button-quiet','Next');prev.type=next.type='button';prev.disabled=page===0;next.disabled=(page+1)*25>=filtered.length;
      prev.onclick=()=>{page--;draw();};next.onclick=()=>{page++;draw();};nav.append(prev,el('span','',`${filtered.length} records · Page ${page+1} of ${Math.max(1,Math.ceil(filtered.length/25))}`),next);host.append(nav);
    };draw();
  }
  function peopleTable(host,key,ref,columns){
    let offset=0,epoch=0,timer,current=null;const size=25;
    const search=el('input');search.type='search';search.placeholder='Search people';search.setAttribute('aria-label','Search related people');
    const status=el('span'),body=el('div'),controls=el('div','migration-pagination'),previous=el('button','button button-quiet','Previous'),next=el('button','button button-quiet','Next'),csv=el('button','button button-quiet','Export CSV');
    for(const b of [previous,next,csv])b.type='button';controls.append(previous,status,next,csv);host.append(search,body,controls);
    const query=()=>{const state=window.SamTable?.query(key)||{};return new URLSearchParams({type:ref.type,id:ref.id,tenant:ref.tenant,search:search.value,limit:size,offset,filters:JSON.stringify(state.filters||[]),sort:state.sort||'name',direction:state.direction||'asc'});};
    async function load(){const ticket=++epoch;previous.disabled=next.disabled=true;status.textContent='Loading…';try{
      const response=await fetch('/api/objects/people?'+query(),{credentials:'same-origin',cache:'no-store'});const data=await response.json();if(!response.ok)throw Error(data.error||`Request failed (${response.status}).`);if(ticket!==epoch)return;
      if(offset&&!(data.people||[]).length&&data.total){offset=Math.max(0,Math.floor((data.total-1)/size)*size);return load();}
      current=data;body.replaceChildren();const rows=window.SamTable?.configure(key,columns,data.people||[],()=>{offset=0;load();},true)||data.people||[];
      const grid=el('table'),head=el('thead'),heading=el('tr'),tbody=el('tbody'),wrap=el('div','table-scroll');grid.dataset.tableManual='';
      columns.forEach(c=>heading.append(el('th','',c.label)));head.append(heading);grid.append(head,tbody);wrap.append(grid);body.append(wrap);
      for(const row of rows){const tr=el('tr');columns.forEach(c=>tr.append(add(el('td'),c.render?c.render(row):el('span','',text(c.get(row))))));tbody.append(tr);}
      window.SamTable?.attach(grid,key);if(!rows.length)body.append(el('p','','None'));
      status.textContent=`${data.total} people · Page ${Math.floor(offset/size)+1} of ${Math.max(1,Math.ceil(data.total/size))}`;
    }catch(error){if(ticket===epoch)status.textContent=error.message;}finally{if(ticket===epoch){previous.disabled=offset===0;next.disabled=!current||offset+size>=current.total;}}}
    search.addEventListener('input',()=>{offset=0;clearTimeout(timer);timer=setTimeout(load,200);});previous.onclick=()=>{offset=Math.max(0,offset-size);load();};next.onclick=()=>{offset+=size;load();};csv.onclick=()=>{const q=query();q.set('format','csv');const a=el('a');a.href='/api/objects/people?'+q;a.click();};load();
  }
  function render(host,data,ref){
    ref={...ref,selfProfile:!!data.self_profile,tenant:uuid(data.tenant_id)?data.tenant_id:ref.tenant};
    host.replaceChildren();
    if(data.resolution){host.append(el('p','',data.resolution==='Ambiguous'?'More than one collected user matches this name. Select the correct record.':'No collected directory user matches this name or email.'));
      for(const p of list(data.candidates))host.append(add(el('p'),link({...ref,id:p.id,lookup:''},`${p.display_name} · ${p.upn||p.mail||p.id}`)));return;
    }
    const title=el('div','platform-record-heading');title.append(el('h2','',data.name||data.display_name||ref.id),el('p','small-label',`${ref.workspace} · ${data.upn||data.code||ref.id}`));host.append(title);
    const sections=ref.type==='user'?['Summary','Groups','Devices','M365','Authority','Applications','Logins']:ref.type==='business-unit'?['Summary','Users','Applications']:ref.type==='group'?['Summary','Members','Authority','Applications']:['Summary','Members','Applications'];
    const tabs=el('div','service-tabs'),panels=new Map(),buttons=[];tabs.setAttribute('role','tablist');tabs.setAttribute('aria-label','Record sections');host.append(tabs);
    const prefix='record-'+(++render.serial);
    function select(index,focus=false){buttons.forEach((b,i)=>{const active=i===index;b.setAttribute('aria-selected',String(active));b.tabIndex=active?0:-1;panels.get(sections[i]).hidden=!active;});if(focus)buttons[index].focus();}
    sections.forEach((name,index)=>{const button=el('button','service-tab',name),panel=el('section','platform-record-panel');button.type='button';button.id=`${prefix}-tab-${index}`;panel.id=`${prefix}-panel-${index}`;button.setAttribute('role','tab');button.setAttribute('aria-controls',panel.id);panel.setAttribute('role','tabpanel');panel.setAttribute('aria-labelledby',button.id);button.onclick=()=>select(index);button.onkeydown=event=>{let i;if(event.key==='ArrowRight')i=(index+1)%sections.length;else if(event.key==='ArrowLeft')i=(index+sections.length-1)%sections.length;else if(event.key==='Home')i=0;else if(event.key==='End')i=sections.length-1;else return;event.preventDefault();select(i,true);};buttons.push(button);panels.set(name,panel);tabs.append(button);host.append(panel);});
    const summary=panels.get('Summary');
    if(panels.has('Devices')) {
      const panel=panels.get('Devices'),inventory=data.devices||{};
      panel.append(el('p','small-label',`Entra devices · ${text(inventory.source?.status||'Not collected')} · Collected ${text(inventory.source?.collected_at)}. Registered users and owners show a device association, not proof of the person using it.`));
      panel.append(el('p','small-label','Hardware uses retained Intune inventory with Entra manufacturer/model fallback. Serial numbers require endpoint access and a unique matching Intune record; missing or multiple records remain unknown.'));
      if(inventory.source?.last_error)panel.append(el('p','notice error-notice',inventory.source.last_error));
      const h=el('div');panel.append(h);table(h,`${ref.workspace}:${ref.tenant}:${ref.id}:devices`,list(inventory.records),[
        {key:'name',label:'Device',get:r=>r.DisplayName,render:r=>{
          if(!inventory.endpoint_access||!uuid(r.Id))return el('span','',r.DisplayName);
          const a=el('a','platform-object-name',r.DisplayName);a.href='/endpoints?'+new URLSearchParams({device:r.Id,workspace:ref.workspace});a.target='_blank';a.rel='noopener noreferrer';a.dataset.platformWindow='true';a.title='Open Endpoint details (new window)';return a;
        }},{key:'os',label:'Operating system',get:r=>[r.OperatingSystem,r.OperatingSystemVersion].filter(Boolean).join(' ')},
        {key:'join',label:'Join type',get:r=>r.TrustType},{key:'managed',label:'Managed',get:r=>r.IsManaged,type:'boolean'},{key:'compliant',label:'Compliant',get:r=>r.IsCompliant,type:'boolean'},
        {key:'manufacturer',label:'Manufacturer',get:r=>r.Hardware?.manufacturer||r.Manufacturer},{key:'model',label:'Model / series',get:r=>r.Hardware?.model||r.Model},{key:'serial',label:'Serial number',get:r=>r.Hardware?.serial},{key:'last_seen',label:'Approximate last sign-in',get:r=>r.ApproximateLastSignInDateTime}
      ]);
    }
    if(panels.has('Authority')) {
      const panel=panels.get('Authority'),observations=data.authority_observations||{};
      panel.append(el('p','small-label','Entra identity authority and Exchange attribute authority are independent. Refreshing this view reads accepted evidence; it does not start collection.'));
      const rows=[['identity','Entra identity'],['exchange','Exchange attributes']].map(([key,label])=>({label,...(observations[key]||{value:null,status:'Not collected'})}));
      table(panel,`${ref.workspace}:${ref.tenant}:${ref.id}:authority`,rows,[{key:'label',label:'Authority',get:r=>r.label},{key:'value',label:'Cloud managed',get:r=>r.value,type:'boolean'},{key:'source',label:'Evidence source',get:r=>r.source},{key:'observed_at',label:'Observed at',get:r=>r.observed_at},{key:'status',label:'Evidence status',get:r=>r.status},{key:'attempt',label:'Latest attempt',get:r=>r.latest_collection_status},{key:'attempt_at',label:'Attempted at',get:r=>r.last_attempt_at},{key:'previous',label:'Previous value',get:r=>r.previous_value,type:'boolean'},{key:'changed',label:'Change observed at',get:r=>r.change_observed_at}]);
      panel.append(el('p','small-label','Unknown is distinct from false. A failed attempt retains the previous observation. Change observed at is the collection time, not the exact transfer time. Exchange authority does not establish writeback verification.'));
    }
    if(ref.type==='user'){
      summary.append(fields([['Display name',data.display_name||data.name],['User principal name',data.upn],['Primary email',data.mail],['Job title',data.job_title],['Department',data.department],['Business unit',data.business_unit_code||data.business_unit?link({...ref,type:'business-unit',id:data.business_unit_code||data.business_unit,lookup:''},[data.business_unit_code,data.business_unit].filter(Boolean).join(' · ')):null],['Account enabled',data.account_enabled],['User type',data.user_type],['Usage location',data.usage_location],['Office',data.office_location],['Mail nickname',data.mail_nickname],['Directory object ID',data.id],['On-premises sync enabled',data.on_premises_sync_enabled],['Last directory sync',data.on_premises_last_sync_at]]));
      summary.append(el('h3','','Proxy addresses'));
      if(!Array.isArray(data.proxy_addresses))summary.append(el('p','small-label','Proxy addresses were not recorded in this directory snapshot.'));
      else if(!data.proxy_addresses.length)summary.append(el('p','small-label','No proxy addresses in the collected directory record.'));
      else {const rows=data.proxy_addresses.map(raw=>{const value=String(raw),colon=value.indexOf(':');return {raw:value,type:colon<0?'Unknown':value.slice(0,colon).toUpperCase(),address:colon<0?value:value.slice(colon+1),primary:value.startsWith('SMTP:')};});const h=el('div');summary.append(h);table(h,`${ref.workspace}:${ref.tenant}:${ref.id}:proxy`,rows,[{key:'type',label:'Type',get:r=>r.type},{key:'address',label:'Address',get:r=>r.address},{key:'primary',label:'Primary SMTP',get:r=>r.primary,type:'boolean'}]);}
      const collected=list(data.sources).find(s=>s.id==='users');summary.append(el('p','small-label',`Directory collected: ${text(collected?.source_completed_at)}`));
      const logins=panels.get('Logins'),activity=data.activity||{},person=list(activity.people)[0]||{};
      logins.append(el('p','small-label',`Retained login evidence · Collected ${text(activity.source_completed_at)}. Latest ${data.login_activity_truncated?'100 events (more retained)':list(data.login_activity).length+' events'}. Viewing does not start collection.`));
      logins.append(fields([['Interactive sign-ins in accepted window',activity.sign_in_count],['Successful sign-ins',person.successful_sign_in_count],['Last observed sign-in',list(data.login_activity)[0]?.created_at||person.last_sign_in_at],['Window starts',activity.window_start],['Window ends',activity.window_end]]));
      const loginRows=el('div');logins.append(loginRows);
      table(loginRows,`${ref.workspace}:${ref.tenant}:${ref.id}:logins`,list(data.login_activity),[{key:'created_at',label:'Login time',get:r=>r.created_at},{key:'application',label:'Application',get:r=>r.application,render:r=>{const cell=el('span');cell.title=r.application_name_source||'';cell.append(r.service_principal_id?link({...ref,type:'application',id:r.service_principal_id,lookup:''},r.application):el('span','',r.application));if(r.application==='Unresolved application')cell.append(el('span','cell-secondary',r.app_id||'Application ID not recorded'));return cell;}},{key:'successful',label:'Successful',type:'boolean',get:r=>r.successful},{key:'error_code',label:'Error code',get:r=>r.error_code}]);
      logins.append(el('p','small-label','Missing evidence is unknown. These are collected interactive sign-ins, not a complete history of every authentication type. Assigned applications are listed separately under Applications.'));
      const groups=panels.get('Groups');table(groups,`${ref.workspace}:${ref.tenant}:${ref.id}:groups`,list(data.groups),[{key:'name',label:'Group',get:r=>r.name,render:r=>link({...ref,type:'group',id:r.id,lookup:''},r.name||r.id)},{key:'members',label:'Members',get:r=>r.member_count,type:'number'},{key:'complete',label:'Membership complete',get:r=>r.complete,type:'boolean'}]);
      const m=panels.get('M365'),m365=data.m365||{},record=m365.record;
      m.append(el('p','small-label',`${text(m365.status)} · ${text(m365.report_period)} · Collected ${text(m365.collected_at)}`));
      if(!record)m.append(el('p','',m365.status==='Ambiguous'?'Multiple M365 report identities match. No usage is attributed to this user.':'No accepted M365 report is linked to this user. Collect M365 for this tenant in Collection Service; refreshing this page reads retained data.'));
      const workloads=['Exchange','OneDrive','Teams','Licensing'],subtabs=el('div','service-tabs m365-tabs'),workloadPanels=[],workloadButtons=[];
      subtabs.setAttribute('role','tablist');subtabs.setAttribute('aria-label','M365 workloads');m.append(subtabs);
      function selectWorkload(index,focus=false){workloadButtons.forEach((b,i)=>{b.setAttribute('aria-selected',String(i===index));b.tabIndex=i===index?0:-1;workloadPanels[i].hidden=i!==index;});if(focus)workloadButtons[index].focus();}
      for(const [index,name] of workloads.entries()){
        const card=el('section','platform-m365-card'),button=el('button','service-tab',name);button.type='button';button.id=`${prefix}-m365-tab-${index}`;card.id=`${prefix}-m365-panel-${index}`;button.setAttribute('role','tab');button.setAttribute('aria-controls',card.id);card.setAttribute('role','tabpanel');card.setAttribute('aria-labelledby',button.id);
        button.onclick=()=>selectWorkload(index);button.onkeydown=event=>{const next=event.key==='ArrowRight'?(index+1)%4:event.key==='ArrowLeft'?(index+3)%4:event.key==='Home'?0:event.key==='End'?3:null;if(next===null)return;event.preventDefault();selectWorkload(next,true);};workloadButtons.push(button);workloadPanels.push(card);subtabs.append(button);
        const capability=list(m365.capabilities).find(c=>c.id===(name==='Licensing'?'licensing':name.toLowerCase()));
        if(capability?.status==='Unavailable')card.append(el('p','small-label','This workload was unavailable during collection.'));
        const grid=el('div');card.append(grid);
        if(name==='Licensing'){
          const licenses=record?.Licenses??data.assigned_licenses;
          table(grid,`${ref.workspace}:${ref.tenant}:${ref.id}:m365:licenses`,list(licenses),[{key:'name',label:'License',get:(r)=>r.SkuPartNumber||r.skuPartNumber||'Not recorded'},{key:'sku',label:'SKU ID',get:r=>r.SkuId||r.skuId}]);
          if(!Array.isArray(licenses))card.append(el('p','small-label','License assignments not recorded.'));
        }else {
          const rows=record?.[name]&&typeof record[name]==='object'?Object.entries(record[name]).map(([field,value])=>({field,value})):[];
          table(grid,`${ref.workspace}:${ref.tenant}:${ref.id}:m365:${name}`,rows,[{key:'field',label:'Field',get:r=>storageValue(r.field,r.value)?r.field.replace(/\s*\(bytes?\)/ig,' (GB)'):r.field},{key:'value',label:'Value',get:r=>storageValue(r.field,r.value)?.display||text(r.value),render:r=>{const storage=storageValue(r.field,r.value),cell=el('span','',storage?.display||text(r.value));if(storage){cell.title=storage.bytes;cell.tabIndex=0;cell.setAttribute('aria-label',`${storage.display}, ${storage.bytes}`);}return cell;}}]);
          if(!rows.length)card.append(el('p','small-label','No report row for this user. Usage is unknown.'));
        }
        m.append(card);
      }
      selectWorkload(0);
    } else {
      summary.append(fields([['Name',data.name],['Code / ID',data.code||data.id],['Members',data.member_count??data.users?.length],['Recorded users',data.observed_user_count??data.users?.length],['Collected',data.source_completed_at],['Portfolio match',data.portfolio_status],['Collection note',data.collection_note||data.basis]]));
      const h=panels.get(ref.type==='business-unit'?'Users':'Members'),columns=[{key:'name',label:'Name',get:r=>r.display_name||r.upn,render:r=>link({...ref,type:'user',id:r.id,lookup:''},r.display_name||r.upn||r.id)},{key:'upn',label:'User principal name',get:r=>r.upn},{key:'department',label:'Department',get:r=>r.department}];if(data.people_page)peopleTable(h,`${ref.workspace}:${ref.tenant}:${ref.id}:members`,ref,columns);else table(h,`${ref.workspace}:${ref.tenant}:${ref.id}:members`,list(data.users),columns);
    }
    if(ref.type==='business-unit'){
      const h=panels.get('Applications');
      if(data.portfolio_status==='Not permitted')h.append(el('p','','Portfolio access is required to view applications.'));
      else {table(h,`${ref.workspace}:${ref.tenant}:${ref.id}:portfolio`,list(data.portfolio_applications),[{key:'name',label:'Portfolio application',get:r=>r.name,render:r=>{const a=el('a','',r.name);a.href='/?'+new URLSearchParams({asset:r.id,workspace:ref.workspace});return a;}},{key:'business_unit',label:'Business line',get:r=>r.business_unit}]);if(data.portfolio_has_more){for(const line of list(data.portfolio_business_lines)){const all=el('a','text-button',`View all ${line} portfolio applications`);all.href='/?'+new URLSearchParams({view:'portfolio',business_unit:line,workspace:ref.workspace});h.append(all);}}if(data.portfolio_status==='Unmatched')summary.append(el('p','','No matching portfolio business line. The collected user value is retained for review.'));}
    }
    else if(panels.has('Applications')){
      const panel=panels.get('Applications'),assigned=el('div');
      if(ref.type==='user')panel.append(el('h3','','Assigned applications'));
      panel.append(assigned);
      table(assigned,`${ref.workspace}:${ref.tenant}:${ref.id}:apps`,list(data.applications||data.groups?.flatMap(g=>g.applications||[])),[{key:'name',label:'Application',get:r=>r.name||r.display_name,render:r=>link({...ref,type:'application',id:r.service_principal_id||r.id,lookup:'',tab:''},r.name||r.display_name||r.id)},{key:'id',label:'Service principal ID',get:r=>r.service_principal_id||r.id}]);
      if(ref.type==='user'){
        if(Object.hasOwn(data,'owned_portfolio')){
          panel.append(el('h3','','Portfolio ownership'));
          const owned=el('div');panel.append(owned);
          table(owned,`${ref.workspace}:${ref.tenant}:${ref.id}:ownership`,list(data.owned_portfolio),[
            {key:'name',label:'Application',get:r=>r.name,render:r=>{const a=el('a','',r.name);a.href='/?'+new URLSearchParams({asset:r.id,workspace:ref.workspace});return a;}},
            {key:'role',label:'Ownership role',get:r=>String(r.role||'').replaceAll('_',' ')},{key:'basis',label:'Basis',get:r=>r.basis}]);
          if(data.owned_portfolio_has_more){const a=el('a','text-button',`View all ${data.owned_portfolio_total} ownership assignments`);a.href='/?'+new URLSearchParams({owner:data.id||ref.id,tenant:data.tenant_id||ref.tenant,workspace:ref.workspace});panel.append(a);}
        }
        const security=data.shadow_ai||{},rows=list(security.apps);
        panel.append(el('h3','','Observed Shadow AI applications'),el('p','small-label',`${text(security.status||'Not collected')} · Observed ${text(security.window_start)} — ${text(security.window_end)}. Discovery and endpoint observations do not establish application assignment or authentication.`));
        if(security.status!=='Not permitted'){
          const h=el('div');panel.append(h);
          table(h,`${ref.workspace}:${ref.tenant}:${ref.id}:shadow-ai`,rows,[
            {key:'identity_basis',label:'User link',get:r=>r.observation?.identity_match},
            {key:'name',label:'Shadow AI application',get:r=>r.name,render:r=>{const a=el('a','',r.name);a.href='/shadow-ai?'+new URLSearchParams({tab:'apps',app:r.id,user:ref.id,workspace:ref.workspace});return a;}},
            {key:'inventory_category',label:'Inventory category',get:r=>r.inventory_category},
            {key:'defender_statuses',label:'Defender tags',get:r=>list(r.defender_statuses).join(', ')||'Not tagged'},
            {key:'risk',label:'Defender score · 10 safest',get:r=>r.risk_score,type:'number'},
            {key:'evidence',label:'Observed through',get:r=>[r.observation?.cloud_apps?'Cloud Apps':'',list(r.observation?.endpoint).length?'Endpoint':''].filter(Boolean).join(', ')},
            {key:'signins',label:'Observed sign-ins',get:r=>r.observation?.authentication?.events,type:'number'},
            {key:'basis',label:'Authentication match',get:r=>r.observation?.authentication?.basis},
            {key:'entra',label:'Entra applications',get:r=>[...list(r.entra_applications),...list(r.catalog_candidates)].map(a=>a.name).join(', '),render:r=>{const links=el('span');for(const a of [...list(r.entra_applications),...list(r.catalog_candidates)])links.append(link({...ref,type:'application',id:a.id,lookup:'',tab:''},a.name+(a.basis?' ('+a.basis+')':'')),el('br'));return links;}}
          ]);
          panel.append(el('p','small-label','Unsanctioned means no matching portfolio or accepted Entra catalog entry. Defender Sanctioned and Monitored tags are shown independently; inventory presence alone is not approval. Domain and name matches remain candidates.'));
        }
      }
    }
    select(Math.max(0,sections.findIndex(name=>name.toLowerCase()===ref.tab)));
  }
  render.serial=0;
  // Shared, request-scoped status. The API has no percentage-complete feed.
  function loading(host,path,type='user'){
    const frame=el('div','api-loading-frame'),image=el('img','api-loading-icon'),body=el('div','api-loading-body'),title=el('strong'),contract=el('div','api-loading-contract'),stage=el('div','api-loading-stage'),elapsed=el('span','api-loading-elapsed'),bar=el('div','api-loading-bar');
    frame.setAttribute('role','status');frame.setAttribute('aria-live','polite');frame.setAttribute('aria-busy','true');
    image.src='/service/assets/entra-icon.svg';image.alt='';image.width=image.height=32;
    elapsed.setAttribute('aria-hidden','true');bar.setAttribute('aria-hidden','true');bar.append(el('span'));
    body.append(title,contract,stage,elapsed,bar);frame.append(image,body);host.append(frame);
    let started=Date.now(),stopped=false;
    function update(path,kind=type){
      const route=String(path).split('?')[0];
      const label=route==='/api/it/activity'?'User activity':route==='/api/profile'?'My profile':route==='/api/objects/people'?'Related people':route==='/api/session'?'Access permissions':({user:'User record',group:'Group record',application:'Application record',package:'Access package','business-unit':'Business unit'})[kind]||'Platform record';
      title.textContent=`Loading ${label.toLowerCase()}`;contract.textContent=`${label} · GET ${route}`;stage.textContent='Waiting for response';started=Date.now();tick();
    }
    function tick(){elapsed.textContent=`${Math.floor((Date.now()-started)/1000)} s elapsed`;}
    update(path);const timer=window.setInterval?.(tick,1000);
    return {element:frame,update,stage:value=>{if(!stopped)stage.textContent=value;},stop:()=>{if(stopped)return;stopped=true;window.clearInterval?.(timer);frame.setAttribute('aria-busy','false');frame.remove();}};
  }
  async function fetchObject(ref,signal,progress){const r=await (window.samReadObject?window.samReadObject(ref,ref.workspace,signal):fetch('/api/objects?'+new URLSearchParams(ref),{credentials:'same-origin',headers:{Accept:'application/json','x-sam-tenant':ref.workspace},signal}));progress?.stage('Reading response');if(!r.ok){let message=`Unable to load record (${r.status}).`;try{message=(await r.json()).error||message;}catch{}throw new Error(message);}return r.json();}
  const dialogs=new WeakMap();
  function prepareDialog(dialog,onClose){
    let state=dialogs.get(dialog);
    if(!state){
      state={};dialogs.set(dialog,state);
      dialog.addEventListener('click',event=>{
        if(event.target!==dialog)return;
        const box=dialog.getBoundingClientRect();
        if(event.clientX<box.left||event.clientX>box.right||event.clientY<box.top||event.clientY>box.bottom)dialog.close();
      });
      dialog.addEventListener('close',()=>{state.onClose?.();if(state.opener?.isConnected)state.opener.focus();});
    }
    state.opener=document.activeElement;state.onClose=onClose;
    return dialog;
  }
  async function open(input){
    const ref=reference(input);if(!ref)return;
    const dialog=el('dialog','detail-dialog platform-record-dialog'),content=el('div','dialog-content'),close=el('button','icon-button','×'),controller=new AbortController();
    close.type='button';close.setAttribute('aria-label','Close record');close.onclick=()=>dialog.close();dialog.setAttribute('aria-label','Platform record details');
    let loaded=null;const heading=el('h2','','Loading record…'),actions=recordActions(ref,()=>loaded);dialog.append(add(el('div','dialog-header'),heading,add(el('div','heading-actions'),actions.element,close)),content);
    document.body.append(dialog);let progress,timer;
    prepareDialog(dialog,()=>{controller.abort();window.clearTimeout?.(timer);progress?.stop();dialog.remove();}).showModal();
    async function load(){
      content.replaceChildren();progress=loading(content,'/api/objects',ref.type);
      timer=window.setTimeout?.(()=>controller.abort(),45000);
      try{const data=await fetchObject(ref,controller.signal,progress);if(dialog.open){progress.stage('Rendering record');loaded=data;ref.id=data.id||ref.id;heading.textContent=data.display_name||data.name||'Record not found';actions.ready();render(content,data,{...ref,id:ref.id});}}
      catch(error){if(dialog.open){const message=error.name==='AbortError'?'The request timed out. Select Retry to load the record again.':error.message;const retry=el('button','button button-quiet','Retry');retry.type='button';retry.onclick=()=>{dialog.close();open(ref);};content.replaceChildren(el('p','notice error-notice',message),retry);}}
      finally{window.clearTimeout?.(timer);progress.stop();}
    }
    await load();
  }
  function fromUrl(href){try{const u=new URL(href,location.href);if(u.origin===location.origin&&u.pathname==='/objects')return reference(Object.fromEntries(u.searchParams));if(u.hostname==='entra.microsoft.com'){const match=u.hash.match(/(?:UserProfileMenuBlade.*?userId|GroupDetailsMenuBlade.*?groupId)\/([a-f0-9-]{36})/i);if(match)return reference({type:match[0].startsWith('User')?'user':'group',id:match[1],tenant:u.searchParams.get('tenantId')});}}catch{}return null;}
  function enhance(root){
    const anchors=[...(root.matches?.('a[href]')?[root]:[]),...root.querySelectorAll('a[href]')];
    for(const a of anchors){if(a.dataset.platformWindow||a.dataset.platformRecord)continue;const ref=fromUrl(a.href);if(!ref)continue;a.dataset.platformRecord='true';a.href=url(ref);a.removeAttribute('target');a.removeAttribute('rel');if(!a.closest('.platform-object-link')&&entra(ref)){const i=icon(ref);a.before(i);}}
  }
  if(typeof document!=='undefined'){
    document.addEventListener('click',event=>{if(event.defaultPrevented||event.button!==0||event.metaKey||event.ctrlKey||event.shiftKey||event.altKey)return;const a=event.target.closest?.('a[href]');if(!a||a.dataset.platformWindow)return;const ref=fromUrl(a.href);if(!ref)return;event.preventDefault();open(ref);});
    document.addEventListener('DOMContentLoaded',()=>{enhance(document);new MutationObserver(records=>records.forEach(r=>r.addedNodes.forEach(n=>{if(n.nodeType===1)enhance(n);}))).observe(document.body,{childList:true,subtree:true});});
  }
  return {link,url,open,render,fetch:fetchObject,fromUrl,prepareDialog,loading};
})();
