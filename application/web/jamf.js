"use strict";
(() => {
  const el=(tag,text,cls)=>{const n=document.createElement(tag);if(text!==undefined)n.textContent=text;if(cls)n.className=cls;return n;};
  const button=(label,action)=>{const b=el('button',label,'button button-quiet');b.type='button';b.onclick=action;return b;};
  const icons={close:'M6 6l12 12M6 18 18 6',refresh:'M20 7v5h-5M20 12a8 8 0 1 0-2 6',device:'M3 3h18v14H3ZM8 21h8M12 17v4'};
  function icon(label,kind,action){const b=button('',action);b.className='icon-button';b.title=label;b.setAttribute('aria-label',label);b.innerHTML=`<svg viewBox="0 0 24 24" aria-hidden="true"><path d="${icons[kind]}"/></svg>`;return b;}
  async function api(path,method='GET',body){const r=await fetch(path,{method,credentials:'same-origin',cache:'no-store',headers:{Accept:'application/json',...(body?{'Content-Type':'application/json','X-Requested-With':'software-asset-manager'}:{})},...(body?{body:JSON.stringify(body)}:{})});const d=await r.json();if(!r.ok)throw Error(d.error||`Request failed (${r.status})`);return d;}
  function modal(title){const d=el('dialog',undefined,'detail-dialog platform-record-dialog'),h=el('div',undefined,'dialog-header'),body=el('div',undefined,'dialog-content'),heading=el('h2',title);heading.id=`jamf-${crypto.randomUUID()}`;d.setAttribute('aria-labelledby',heading.id);h.append(heading,icon('Close','close',()=>d.close()));d.append(h,body);document.body.append(d);window.SamObjects?.prepareDialog(d);d.addEventListener('close',()=>d.remove(),{once:true});d.showModal();return {d,h,body};}
  function loading(host,label){host.replaceChildren();const box=el('div',undefined,'card');if(!host.hasAttribute('role'))box.setAttribute('role','status');box.setAttribute('aria-busy','true');const symbol=el('span');symbol.innerHTML=`<svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" aria-hidden="true"><path d="${icons.device}"/></svg>`;box.append(symbol,el('strong',` ${label}`));const p=el('progress');p.setAttribute('aria-label',label);box.append(p);host.append(box);}
  const display=v=>v==null?'Unknown':typeof v==='object'?JSON.stringify(v):String(v);
  const fields=[['DeviceName','Computer'],['Model','Model'],['SerialNumber','Serial number'],['OsVersion','OS version'],['Managed','Managed'],['FileVaultStatus','FileVault'],['BatteryHealth','Battery health'],['EntraDeviceMatch','Entra match'],['InventoryReportDate','Inventory reported'],['software_count','Applications'],['ReadinessStatus','Readiness']];
  function exports(host,load,title,columns){for(const kind of ['csv','pdf']){const b=button('',async()=>{b.disabled=true;const message=el('p','Preparing export…');message.setAttribute('role','status');host.append(message);try{const data=await load();const rows=data.map(r=>columns.map(([k])=>display(r[k]))),headings=columns.map(([,n])=>n);if(kind==='pdf'){await window.SamTable.printReport({title,headings,rows});}else{const csv=[headings,...rows].map(r=>r.map(v=>`"${String(v).replace(/^[=+@-]/,"'$&").replace(/"/g,'""')}"`).join(',')).join('\r\n');const url=URL.createObjectURL(new Blob(['\ufeff',csv],{type:'text/csv;charset=utf-8'}));const a=el('a');a.href=url;a.download=window.SamTable.reportFilename('Jamf',title);a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);}message.remove();}catch(e){message.textContent=e.message;}finally{b.disabled=false;}});window.SamTable.reportAction(b,kind);host.append(b);}}
  function factValue(key,value){const dd=el('dd');if(key.endsWith('InBytes')&&typeof value==='number'){dd.textContent=`${(value/1e9).toLocaleString(undefined,{maximumFractionDigits:2})} GB`;dd.title=`${value.toLocaleString()} bytes`;}else dd.textContent=display(value);return dd;}
  async function details(id){const {body}=modal('Jamf computer');loading(body,'Jamf · Computer details');try{const data=await api(`/api/jamf/devices/${encodeURIComponent(id)}`),record=data.record;body.replaceChildren(el('h3',record.DeviceName||id));const actions=el('div',undefined,'table-tools');exports(actions,async()=>[record],'Computer details',Object.keys(record).filter(k=>k!=='InstalledSoftware').map(k=>[k,k]));body.append(actions);const tabs=el('div',undefined,'endpoint-tabs'),facts=el('div'),apps=el('div');apps.hidden=true;tabs.append(button('Details',()=>{facts.hidden=false;apps.hidden=true;}),button('Installed software',()=>{facts.hidden=true;apps.hidden=false;}));body.append(tabs,facts,apps);const dl=el('dl',undefined,'setup-definition');for(const [k,v]of Object.entries(record)){if(['InstalledSoftware','Storage','HealthAttributes','Security','Udid','ManagementId','ConfigurationFingerprint'].includes(k))continue;dl.append(el('dt',k.replace(/([a-z])([A-Z])/g,'$1 $2')),factValue(k,v));}facts.append(el('h3',`Readiness: ${data.readiness.status}`),el('p',`Rule version ${data.readiness.rule_version}`),dl);for(const c of data.readiness.checks)facts.append(el('p',`${c.name}: ${c.status}`));const extra=el('details');extra.append(el('summary','Source details'));const pre=el('pre',JSON.stringify({Storage:record.Storage,HealthAttributes:record.HealthAttributes,Security:record.Security,Udid:record.Udid,ManagementId:record.ManagementId},null,2));extra.append(pre);facts.append(extra);const software=record.InstalledSoftware||[],cols=[['name','Application'],['version','Version'],['cfBundleShortVersionString','Short version'],['cfBundleVersion','Build'],['bundleId','Bundle ID'],['path','Path']];softwareTable(apps,software,cols,id);}catch(e){body.textContent=e.message;}}
  function table(host,rows,columns,onClick){const t=el('table'),head=el('thead'),line=el('tr'),body=el('tbody');columns.forEach(([,name])=>line.append(el('th',name)));head.append(line);for(const row of rows){const tr=el('tr');for(const [k]of columns){const td=el('td');if(k==='DeviceName'&&onClick)td.append(button(display(row[k]),()=>onClick(row.Id)));else td.textContent=display(row[k]);tr.append(td);}body.append(tr);}t.dataset.tableManual='true';t.append(head,body);host.append(t);return t;}
  function softwareTable(host, rows, columns, id) {
    const key=`jamf-software:${window.samTenant||'DSUS'}:${id}`;
    const schema=columns.map(([key,label])=>({key,label,get:r=>r[key],type:'text'}));
    let page=0;
    function render(reset=false) {
      if(reset)page=0;
      const filtered=window.SamTable.configure(key,schema,rows,()=>render(true));
      host.replaceChildren();
      const t=table(host,filtered.slice(page*50,(page+1)*50),columns);
      window.SamTable.attach(t,key);
      const nav=el('div',undefined,'table-tools');
      nav.append(el('span',`${filtered.length} applications`));
      if(page)nav.append(button('Previous',()=>{page--;render();}));
      if((page+1)*50<filtered.length)nav.append(button('Next',()=>{page++;render();}));
      host.append(nav);if(!filtered.length)host.append(el('p','None'));
    }
    render();
  }
  async function inventory(){
    const {body,h}=modal('Jamf computers'),grid=el('div'),message=el('div');
    message.setAttribute('role','status');
    const key=`jamf-computers:${window.samTenant||'DSUS'}`;
    const schema=fields.map(([key,label])=>({key,label,get:r=>r[key],type:key==='Managed'?'boolean':key==='software_count'?'number':'text'}));
    let offset=0,busy=false,pending=false;
    function query(page){const q=window.SamTable.query(key);return new URLSearchParams({offset:page,limit:100,filters:JSON.stringify(q.filters),sort:q.sort,direction:q.direction});}
    async function all(){let page=0,rows=[];const snapshot=query(0);for(;;){snapshot.set('offset',page);const data=await api(`/api/jamf/devices?${snapshot}`);rows.push(...data.items);if(!data.has_more)return rows;if(data.next_offset<=page||data.next_offset>1000000)throw Error('Export exceeded the supported inventory bound');page=data.next_offset;}}
    function changed(){offset=0;load();}
    window.SamTable.configure(key,schema,[],changed,true);
    async function load(){
      if(busy){pending=true;return;}busy=true;
      loading(message,'Jamf · Computer inventory');
      try{
        const data=await api(`/api/jamf/devices?${query(offset)}`);
        window.SamTable.configure(key,schema,data.items,changed,true);
        grid.replaceChildren();const t=table(grid,data.items,fields,details);window.SamTable.attach(t,key);
        exports(t.previousElementSibling,all,'Filtered computers',fields);
        if(!data.items.length)grid.append(el('p','None'));
        const nav=el('div',undefined,'table-tools');
        if(offset)nav.append(button('Previous',()=>{offset=Math.max(0,offset-100);load();}));
        if(data.has_more)nav.append(button('Next',()=>{offset=data.next_offset;load();}));
        grid.append(nav);message.replaceChildren();
      }catch(e){message.replaceChildren(el('p',e.message,'error-message'));}
      finally{busy=false;if(pending){pending=false;load();}}
    }
    h.insertBefore(icon('Refresh Jamf inventory','refresh',load),h.lastChild);body.append(message,grid);await load();
  }
  async function configure(){
    const {body,d}=modal('Jamf connection');loading(body,'Jamf · Connection settings');
    try{
      const state=await api('/service/api/jamf');
      const direct='jamf-pro-inventory-v4',gateway='jamf-platform-pro-inventory-v4';
      const config=state.connection?.config||{connection_id:crypto.randomUUID(),origin:'',client_id:'',vault_name:'',secret_name:'',tenant_id:state.directory_id||'',profile:gateway,enabled:false,site_ids:[],attributes:{},entra_attribute_id:null,entra_attribute_provenance:null,freshness_hours:24,readiness:{version:0,minimum_os:null,minimum_free_bytes:null,maximum_inventory_age_hours:null,require_managed:false,require_filevault:false,require_healthy_battery:false,applications:{}}};
      body.replaceChildren();const form=el('form'),grid=el('div',undefined,'setup-grid'),inputs={};
      const typeLabel=el('label','Connection type','setup-field'),type=el('select');
      type.setAttribute('aria-label','Connection type');
      for(const [value,label]of [[gateway,'Jamf Platform Gateway'],[direct,'Direct Jamf Pro instance']]){const option=el('option',label);option.value=value;type.append(option);}
      type.value=config.profile;type.disabled=!state.can_edit;typeLabel.append(type);grid.append(typeLabel);
      const scopeLabel=el('label','Gateway scope','setup-field'),scope=el('select');scope.setAttribute('aria-label','Gateway scope');
      for(const [value,label]of [['environment','Environment'],['tenant','Tenant']]){const option=el('option',label);option.value=value;scope.append(option);}
      scope.value=config.gateway_tenant_id?'tenant':'environment';scope.disabled=!state.can_edit;scopeLabel.append(scope);grid.append(scopeLabel);
      for(const [key,label,inputType]of [['origin','API base URL','url'],['gateway_environment_id','Jamf environment ID','text'],['gateway_tenant_id','Jamf tenant ID','text'],['client_id','API client ID','text'],['tenant_id','Workspace directory ID','text'],['vault_name','Key Vault name','text'],['secret_name','Client secret reference name','text'],['freshness_hours','Freshness (hours)','number']]){
        const l=el('label',label,'setup-field'),input=el('input');input.type=inputType;input.value=config[key]??'';input.required=true;input.disabled=!state.can_edit;
        if(key==='tenant_id')input.readOnly=true;
        if(key==='gateway_environment_id')input.title='Environment ID supplied for the Jamf Platform integration. Sent as X-Environment-Id.';
        if(key==='gateway_tenant_id')input.title='Jamf Account → Integration details → tenant ID. This is not the Entra directory ID.';
        l.append(input);grid.append(l);inputs[key]=input;
      }
      function connectionType(){const isGateway=type.value===gateway;scopeLabel.hidden=!isGateway;scope.disabled=!state.can_edit||!isGateway;for(const key of ['gateway_environment_id','gateway_tenant_id']){const active=isGateway&&key===`gateway_${scope.value}_id`;inputs[key].parentElement.hidden=!active;inputs[key].required=active;inputs[key].disabled=!state.can_edit||!active;}inputs.origin.placeholder=isGateway?'https://us.api.jamfcloud.com':'https://datasite.jamfcloud.com';inputs.origin.title=isGateway?'Regional Gateway origin: us, eu or apac.api.jamfcloud.com. Use the region from Jamf Account.':'Exact Jamf Pro instance origin.';}
      type.onchange=connectionType;scope.onchange=connectionType;connectionType();
      const enabled=el('input');enabled.type='checkbox';enabled.checked=config.enabled;enabled.disabled=!state.can_edit;const enableLabel=el('label','Enable Jamf collection');enableLabel.append(enabled);
      const advanced=el('details');advanced.append(el('summary','Scope, health attributes and readiness'));const advancedInputs={};
      for(const [key,label]of [['site_ids','Site IDs'],['attributes','Health attribute definitions'],['readiness','Readiness policy']]){const l=el('label',label,'setup-field'),input=el('textarea');input.value=JSON.stringify(config[key],null,2);input.rows=5;input.disabled=!state.can_edit;l.append(input);advanced.append(l);advancedInputs[key]=input;}
      for(const [key,label]of [['entra_attribute_id','Verified Entra device ID attribute'],['entra_attribute_provenance','Verified mapping provenance']]){const l=el('label',label,'setup-field'),input=el('input');input.value=config[key]||'';input.disabled=!state.can_edit;l.append(input);advanced.append(l);inputs[key]=input;}
      const status=el('div');status.setAttribute('role','status');const save=button('Save connection');save.type='submit';save.disabled=!state.can_edit;
      let dirty=false,generation=0,pollTimer;
      const active=result=>['Queued','Running'].includes(result?.status);
      function stopPolling(){generation++;clearTimeout(pollTimer);}
      function showCheck(result){
        if(active(result)){loading(status,`Jamf · ${result.status==='Queued'?'Waiting for validation worker':'Validating read access'}`);return;}
        const mappings=(result.attribute_definitions||[]).filter(a=>a.coverage!=='Available');
        status.textContent=result.status==='Passed'?`Passed: ${result.sampled} sampled; ${result.total_computers} computers available.${mappings.length?' Health mappings: '+mappings.map(a=>`${a.name||a.id}: ${a.coverage}`).join(', ')+'.':''}`:result.message||'Jamf validation failed.';
      }
      function follow(result){
        stopPolling();const token=generation;let attempts=0;showCheck(result);test.disabled=!state.can_edit||active(result)||dirty;
        async function poll(){
          try{const latest=await api('/service/api/jamf');if(token!==generation||!d.open)return;
            const check=latest.connection?.check;
            if(latest.connection?.version!==state.connection?.version||check?.id!==result.id)throw Error('Jamf configuration or validation changed. Reopen the connection to refresh.');
            showCheck(check);if(active(check)){if(++attempts>=160)throw Error('Validation is still pending. Reopen the connection to check its status.');pollTimer=setTimeout(poll,2000);}else test.disabled=!state.can_edit||dirty;
          }catch(e){if(token===generation&&d.open){status.textContent=e.message;test.disabled=!state.can_edit||dirty;}}
        }
        if(active(result))pollTimer=setTimeout(poll,2000);
      }
      const test=button('Validate read access',async()=>{stopPolling();const token=generation;test.disabled=true;loading(status,'Jamf · Starting validation worker');try{const result=await api('/service/api/jamf/check','POST',{});if(token===generation&&d.open)follow(result);}catch(e){if(token===generation&&d.open){status.textContent=e.message;test.disabled=!state.can_edit||dirty;}}});
      test.disabled=!state.can_edit||!state.connection;
      // Validation applies only to saved settings; closing or editing cancels UI polling.
      function edited(){dirty=true;stopPolling();test.disabled=true;status.replaceChildren();}
      form.addEventListener('input',edited);form.addEventListener('change',edited);d.addEventListener('close',stopPolling,{once:true});
      form.append(grid,enableLabel,advanced,save,test,status);body.append(form);
      if(state.connection?.check)follow(state.connection.check);
      form.onsubmit=async e=>{e.preventDefault();stopPolling();const revision=generation;save.disabled=true;status.textContent='Saving Jamf configuration…';try{const next={...config,profile:type.value,enabled:enabled.checked};for(const [key,input]of Object.entries(inputs))next[key]=key==='freshness_hours'?Number(input.value):input.value.trim()||null;for(const key of ['gateway_environment_id','gateway_tenant_id'])if(type.value===direct||key!==`gateway_${scope.value}_id`)delete next[key];for(const [key,input]of Object.entries(advancedInputs))next[key]=JSON.parse(input.value);const result=await api('/service/api/jamf','PUT',{version:state.connection?.version||0,config:next});state.connection={version:result.version,config:next};dirty=revision!==generation;status.textContent=dirty?'Saved. Save your newer edits before validating.':'Saved. Validate read access before running collection.';test.disabled=dirty;}catch(e){status.textContent=e.message;}finally{save.disabled=!state.can_edit;}};
    }catch(e){body.textContent=e.message;}
  }
  window.SamJamf={configure,inventory,details};
  const setup=document.getElementById('ingestion-setups');if(setup){const b=button('Jamf connection',configure);setup.prepend(b);}
  const tabs=document.querySelector('.endpoint-tabs');if(tabs)tabs.append(button('Jamf computers',inventory));
})();
