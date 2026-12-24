"use strict";
(()=>{
 const $=s=>document.querySelector(s),node=(tag,text)=>{const n=document.createElement(tag);if(text!==undefined)n.textContent=text;return n;};
 const workspace=window.samTenant||'DSUS',key=`insights:${workspace}`,storageKey=`sam:insights:reports:v1:${workspace}`;
 const state={catalog:null,apps:[],rows:[],columns:[],visible:[],page:1,more:false,ready:false,sequence:0,controller:null};
 const labels={"portfolio-ownership":"Portfolio ownership","migration-readiness":"VALU8 → DSUS migration readiness","upn-impact":"Blueflame / Grata → Datasite UPN impact",'guest-access':'Guest access · SDHC','user-authority':'User cloud authority',daily:'Daily application comparison','daily-users':'Daily application users','business-unit':'Apps by Business Unit','user-domain':'Apps by user domain',attribute:'Apps by custom security attribute','app-domain':'Apps by application domain',source:'Source records'};
 const schemas={"portfolio-ownership":["application", "business_unit", "ownership_role", "owner_type", "ownership_type", "owner_name", "owner_email", "owner_id", "cost_center_code", "cost_center_name", "resolution", "basis", "lifecycle", "owner_attestation", "annual_cost", "currency", "asset_id", "asset_version", "workspace"],"migration-readiness":["name", "source_upn", "destination_name", "destination_upn", "match_status", "match_method", "readiness", "disposition", "migration_progress", "decision_reason", "source_enabled", "destination_enabled", "source_app_count", "destination_app_count", "application_gap_count", "application_access_gaps", "source_apps", "destination_apps", "source_licenses", "destination_licenses", "source_m365", "destination_m365", "readiness_notes", "source_collected_at", "destination_collected_at", "source_evidence_dates", "destination_evidence_dates", "user_id", "source_workspace", "destination_user_id", "destination_workspace"],"upn-impact":["name", "current_upn", "proposed_upn", "application", "impact", "relationship_basis", "account_enabled", "user_type", "onpremises_sync_enabled", "mail", "proxy_addresses", "sso_mode", "publisher", "dynamic_group_rules", "upn_mappings", "upn_conflicts", "mail_or_alias_conflicts", "observed_successful_logins", "last_observed_login", "recommended_action", "evidence_notes", "directory_collected_at", "evidence_dates", "user_id", "service_principal_id"],'guest-access':['name', 'userprincipalname', 'email', 'account_created_at', 'account_enabled', 'ticket_key', 'sponsor', 'requested_start_date', 'requested_end_date', 'access_action', 'requested_access', 'submitted_by', 'reporter', 'requested_for', 'ticket_status', 'ticket_created_at', 'ticket_updated_at', 'match_status', 'quality_flags', 'ticket_url', 'directory_collected_at', 'requests_collected_at', 'user_id'],'user-authority':['name','userprincipalname','costcenter','iscloudmanaged','isexchangecloudmanaged','costcenter_name','entra_observed_at','exchange_observed_at','entra_status','exchange_status','user_id'],'app-domain':['domain','application','service_principal_id','basis'],daily:['date','application','coverage','unique_logins','unique_users','failed_logins'], 'daily-users':['date','application','user_name','upn','unique_logins','failed_logins','coverage','user_id','service_principal_id'],'business-unit':['business_unit','application','portfolio_id','basis'],'user-domain':['group','application','active_users','service_principal_id','basis'],attribute:['group','application','active_users','service_principal_id','basis']};
 const pretty={ownership_role:"Owner role",owner_type:"Owner type",ownership_type:"Ownership composition",owner_name:"Owner name",owner_email:"Owner email",owner_id:"Owner ID",cost_center_code:"Cost center code",cost_center_name:"Cost center name",resolution:"Owner resolution",lifecycle:"Lifecycle",owner_attestation:"Business owner attestation",annual_cost:"Asset annual cost (repeated)",currency:"Currency",asset_id:"Asset ID",asset_version:"Asset version",workspace:"Workspace",source_m365:"VALU8 M365 summary",destination_m365:"DSUS M365 summary",dynamic_group_rules:"UPN-sensitive current group rules","name":"Name","source_upn":"VALU8 UPN","destination_name":"DSUS name","destination_upn":"DSUS UPN","match_status":"Match status","match_method":"Match method","readiness":"Readiness assessment","disposition":"Disposition","migration_progress":"Migration progress","decision_reason":"Decision reason","source_enabled":"Source enabled","destination_enabled":"Destination enabled","source_app_count":"Source app count","destination_app_count":"Destination app count","application_gap_count":"Application gap count","application_access_gaps":"Apps needing DSUS access validation","source_apps":"Source apps","destination_apps":"Destination apps","source_licenses":"Source licenses","destination_licenses":"Destination licenses","readiness_notes":"Readiness notes","source_collected_at":"Source collected at","destination_collected_at":"Destination collected at","source_evidence_dates":"Source evidence dates","destination_evidence_dates":"Destination evidence dates","user_id":"User id","source_workspace":"Source workspace","destination_user_id":"Destination user id","destination_workspace":"Destination workspace","current_upn":"Current UPN","proposed_upn":"Proposed UPN","application":"Application","impact":"Impact","relationship_basis":"Relationship basis","account_enabled":"Account enabled","user_type":"User type","onpremises_sync_enabled":"Onpremises sync enabled","mail":"Mail","proxy_addresses":"Proxy addresses","sso_mode":"Sso mode","publisher":"Publisher","upn_mappings":"Upn mappings","upn_conflicts":"Upn conflicts","mail_or_alias_conflicts":"Mail or alias conflicts","observed_successful_logins":"Observed successful logins","last_observed_login":"Last observed login","recommended_action":"Recommended action","evidence_notes":"Evidence notes","directory_collected_at":"Directory collected at","evidence_dates":"Evidence dates","service_principal_id":"Service principal id",email:'Guest email',account_created_at:'Account created',account_enabled:'Account enabled',ticket_key:'Jira ticket',sponsor:'Sponsor / liaison',requested_start_date:'Requested start',requested_end_date:'Requested end',access_action:'Access action',requested_access:'Requested access',submitted_by:'Submitted by',reporter:'Reporter',requested_for:'Requested for',ticket_status:'Ticket status',ticket_created_at:'Ticket created',ticket_updated_at:'Ticket updated',match_status:'Match status',quality_flags:'Quality flags',ticket_url:'Ticket URL',directory_collected_at:'Directory collected',requests_collected_at:'Requests collected',name:'Name',userprincipalname:'UserPrincipalName',costcenter:'CostCenter',iscloudmanaged:'IsCloudManaged',isexchangecloudmanaged:'IsExchangeCloudManaged',costcenter_name:'Cost center name',entra_observed_at:'Entra observed at',exchange_observed_at:'Exchange observed at',entra_status:'Entra collection status',exchange_status:'Exchange collection status',domain:'Domain',date:'UTC day',application:'Application',coverage:'Coverage',unique_logins:'Unique logins',unique_users:'Unique users',failed_logins:'Failed attempts',user_name:'User name',upn:'User principal name',user_id:'User ID',service_principal_id:'Application ID',business_unit:'Business Unit',portfolio_id:'Portfolio ID',basis:'Relationship basis',group:'Group',active_users:'Active users',comparison_date:'Prior UTC day',previous_users:'Prior unique users',user_change:'User change'};
 const today=new Date();today.setUTCDate(today.getUTCDate()-1);$('#report-to').value=today.toISOString().slice(0,10);today.setUTCDate(today.getUTCDate()-29);$('#report-from').value=today.toISOString().slice(0,10);
 function kind(){return $('#report-kind').value;}
 function size(){return Number($('#report-size').value)||50;}
 function error(message){$('#insights-error').textContent=message;$('#insights-error').hidden=!message;}
 async function api(path,signal){
  const controller=new AbortController(),cancel=()=>controller.abort();let timedOut=false;
  if(signal?.aborted)cancel();else signal?.addEventListener('abort',cancel,{once:true});
  const timer=setTimeout(()=>{timedOut=true;controller.abort();},45000);
  try{const r=await fetch(path,{credentials:'same-origin',signal:controller.signal});let d;
   try{d=await r.json();}catch{throw Error(`Report service returned an unreadable response (${r.status}). Refresh or retry.`);}
   if(!r.ok)throw Error(d.error||`Report request failed (${r.status})`);return d;
  }catch(e){if(timedOut)throw Error('Report did not respond within 45 seconds. Narrow the date range or filters and retry.');throw e;}
  finally{clearTimeout(timer);signal?.removeEventListener('abort',cancel);}
 }
 let sharedReports=[],canManage=false,saving=false,loadedReports=false;
 function localReports(){try{const data=JSON.parse(localStorage.getItem(storageKey)||'[]');return Array.isArray(data)?data:[];}catch{return [];}}
 function canonical(r){const copy=JSON.parse(JSON.stringify(r));delete copy.source;const stable=v=>Array.isArray(v)?v.map(stable):v&&typeof v==='object'?Object.fromEntries(Object.keys(v).sort().map(k=>[k,stable(v[k])])):v;return JSON.stringify(stable(copy));}
 function unmigrated(){return localReports().filter(r=>!sharedReports.some(s=>canonical(s.definition)===canonical(r)));}
 function saved(){return [...sharedReports.map(r=>r.definition),...unmigrated()];}
 function saveControls(){for(const id of ['save-report','report-code-save','report-migrate'])$('#'+id).disabled=!loadedReports||!canManage||saving;$('#report-migrate').hidden=!localReports().length;}
 function savedList(){const select=$('#saved-report');select.replaceChildren(new Option('Choose a saved report',''));sharedReports.forEach((r,i)=>select.add(new Option(r.definition.name+' · Workspace',String(i))));unmigrated().forEach((r,i)=>select.add(new Option(r.name+' · This browser',String(sharedReports.length+i))));saveControls();}
 async function loadReports(){loadedReports=false;canManage=false;saveControls();const data=await api('/api/insights/saved-reports');sharedReports=data.reports;canManage=data.can_manage;loadedReports=true;savedList();$('#report-storage-status').textContent=canManage?'New reports are saved to this workspace and available across browsers and MCP.':'Workspace reports are read-only. An administrator can grant Insights write access. Browser-saved reports remain available.';}
 async function persistReport(entry){const controller=new AbortController(),timer=setTimeout(()=>controller.abort(),45000);try{const response=await fetch('/api/insights/saved-reports',{method:'POST',credentials:'same-origin',headers:{'Content-Type':'application/json','X-Requested-With':'software-asset-manager'},body:JSON.stringify({definition:entry,version:0}),signal:controller.signal});const data=await response.json();if(!response.ok)throw Error(data.error||'Report save failed.');return data;}catch(e){if(e.name==='AbortError')throw Error('Save timed out. Refresh Saved reports before retrying; the server may have saved it.');throw e;}finally{clearTimeout(timer);}}
 function systemName(){return kind()==='source'?`${source()?.label||'Source'}-${source()?.collection||'records'}`:labels[kind()];}
 function prepareCopy(original=systemName()){
  const base=original.replace(/ · \d{4}-\d{2}-\d{2}T[\d:.]+Z(?: \(\d+\))?$/,'');
  const stamp=new Date().toISOString(),names=saved().map(r=>r.name?.toLowerCase());let name='',suffix='',index=1;
  do{name=base.slice(0,100-stamp.length-3-suffix.length)+' · '+stamp+suffix;suffix=` (${++index})`;}while(names.includes(name.toLowerCase()));
  $('#report-name').value=name;
 }
 function source(){return state.catalog?.sources[Number($('#report-source').value)];}
 function columnKey(){return `sam:insights:columns:v1:${workspace}:${kind()}:${kind()==='source'?source()?.source+'/'+source()?.collection:''}`;}
 function reportName(){return $('#report-name').value.trim()||(kind()==='source'?`${source()?.label||'Source'}-${source()?.collection||'records'}`:labels[kind()]);}
 function availableKeys(reportKind,selectedSource,compare){
  const keys=reportKind==='source'?[...(selectedSource?.columns||[])]:[...(schemas[reportKind]||[])];
  if(reportKind==='user-authority')keys.push(...(state.catalog?.sources.find(s=>s.source==='users'&&s.collection==='Users')?.columns||[]));
  if(reportKind==='daily'&&compare)keys.push('comparison_date','previous_users','user_change');
  return [...new Set(keys)];
 }
 function schema(){return availableKeys(kind(),source(),$('#compare-period').checked).map(k=>({key:k,label:pretty[k]||k,...(kind()==='source'&&Array.isArray(source()?.searchable_columns)?{sortable:source().searchable_columns.includes(k),filterable:source().searchable_columns.includes(k)}:{}),...(['iscloudmanaged','isexchangecloudmanaged','IsCloudManaged','account_enabled','source_enabled','destination_enabled','onpremises_sync_enabled'].includes(k)?{type:'boolean'}:kind()==='user-authority'?{}:/^(annual_cost|asset_version|unique_logins|unique_users|failed_logins|active_users|previous_users|user_change|observed_successful_logins|source_app_count|destination_app_count|application_gap_count)$/.test(k)?{type:'number'}:{})}));}
 function setColumns(preferred,system=false){state.columns=schema();const keys=state.columns.map(c=>c.key);let selected=preferred;if(!system)try{selected ||= JSON.parse(localStorage.getItem(columnKey())||'null');}catch{}state.visible=Array.isArray(selected)?[...new Set(selected)].filter(c=>keys.includes(c)):keys.filter(c=>!['user_id','service_principal_id','portfolio_id','basis'].includes(c)).slice(0,kind()==='daily'?20:kind()==='user-authority'?5:kind()==='guest-access'?9:8);if(!Array.isArray(selected)){const defaults={'portfolio-ownership':['application','business_unit','ownership_role','owner_type','owner_name','cost_center_code','resolution','lifecycle'],'migration-readiness':['name','source_upn','destination_name','destination_upn','readiness','application_gap_count','match_method','disposition'],'upn-impact':['name','current_upn','proposed_upn','application','impact','relationship_basis','observed_successful_logins','account_enabled']};if(defaults[kind()])state.visible=defaults[kind()];}if(!state.visible.length)state.visible=keys.slice(0,8);$('#attribute-set').value='';$('#attribute-set-name').value='';$('#attribute-set-status').textContent='';attributeControls();}
 function persistColumns(){try{localStorage.setItem(columnKey(),JSON.stringify(state.visible));$('#report-save-status').textContent='Columns saved for this report and workspace.';}catch{$('#report-save-status').textContent='Columns apply for this visit; browser storage is unavailable.';}}
 // Attribute sets contain schema field names only, never report rows or credentials.
 function attributeKey(){return columnKey().replace('sam:insights:columns:', 'sam:insights:attribute-sets:');}
 function attributeSets(){
  const raw=localStorage.getItem(attributeKey());if(!raw)return [];
  const sets=JSON.parse(raw);
  if(!Array.isArray(sets)||sets.length>50||sets.some(s=>!s||typeof s.name!=='string'||!s.name.trim()||s.name.length>100||!Array.isArray(s.columns)||!s.columns.length||s.columns.some(k=>typeof k!=='string')))
   throw Error('Saved attribute sets could not be read. Existing settings have been retained.');
  return sets;
 }
 function attributeMessage(text){$('#attribute-set-status').textContent=text;$('#attribute-dialog-status').textContent=text;}
 function attributeControls(){
  const select=$('#attribute-set'),selected=select.value;let sets=[];
  select.replaceChildren(new Option('Saved attributes',''));
  try{sets=attributeSets();sets.forEach(s=>select.add(new Option(s.name,s.name)));}
  catch{attributeMessage('Saved sets are unavailable. Columns still work for this visit.');}
  select.value=sets.some(s=>s.name===selected)?selected:'';
  $('#attribute-set-open').disabled=$('#attribute-set-save').disabled=!state.columns.length;
  $('#attribute-set-manage').hidden=!select.value;
  $('#attribute-set-update').disabled=$('#attribute-set-delete').disabled=!select.value;
  $('#report-columns').replaceChildren(window.SamTable.columnPicker(state.columns,state.visible,keys=>{applyAttributes(keys);attributeMessage('Columns changed.');}));
  schemaControls();
 }
 let schemaChoices=[];
 function definitionMessage(text,failed=false){const el=$('#report-definition-status');el.textContent=text;el.className=failed?'notice error-notice':'small-label';}
 function filterSchema(){
  const term=$('#report-schema-search').value.trim().toLowerCase();let shown=0;
  for(const {label,box,column} of schemaChoices){label.hidden=![column.key,column.label].some(v=>v.toLowerCase().includes(term));if(!label.hidden)shown++;}
  $('#report-schema-count').textContent=`${shown} of ${schemaChoices.length} fields shown · ${schemaChoices.filter(c=>c.box.checked).length} selected for output`;
 }
 function schemaControls(){
  const host=$('#report-schema-fields');host.replaceChildren();schemaChoices=[];
  const origin=kind()==='source'?`${source()?.label||'Source'} / ${source()?.collection||'No collection'}`:labels[kind()];
  $('#report-schema-context').textContent=`${origin} · ${workspace}. ${kind()==='source'?'All fields from the collected source schema; value types are not declared by the catalog.':kind()==='user-authority'?'All collected user fields plus current Entra and Exchange authority observations.':'All fields in this report’s result schema, including fields not selected for output.'}`;
  for(const column of state.columns){
   const label=node('label'),box=node('input'),text=node('span'),name=node('strong',column.label),field=node('code',column.key);
   box.type='checkbox';box.value=column.key;box.checked=state.visible.includes(column.key);
   text.append(name,field,node('small',kind()==='source'?'Type not declared':`${column.type||'text'} filter`));label.append(box,text);host.append(label);
   schemaChoices.push({label,box,column});box.addEventListener('change',()=>{filterSchema();$('#report-schema-status').textContent='Selection changed. Apply output fields to update the builder.';});
  }
  $('#report-definition-validate').disabled=!state.catalog;$('#report-schema-apply').disabled=!state.columns.length;
  $('#report-schema-status').textContent='Select fields, then apply them to the builder. Save report keeps the definition in this browser.';filterSchema();
 }
 $('#report-schema-search').addEventListener('input',filterSchema);
 $('#report-schema-reset').addEventListener('click',schemaControls);
 $('#report-schema-apply').addEventListener('click',()=>{
  const selected=schemaChoices.filter(c=>c.box.checked).map(c=>c.column.key);
  if(!selected.length){$('#report-schema-status').textContent='Select at least one output field.';return;}
  state.visible=[...state.visible.filter(k=>selected.includes(k)),...selected.filter(k=>!state.visible.includes(k))];
  persistColumns();state.page=1;invalidate();attributeControls();
  $('#report-schema-status').textContent=`Applied ${state.visible.length} output fields. Generate report to refresh results; Save report keeps the definition.`;
 });
 $('#report-definition-validate').addEventListener('click',()=>{
  if(!state.catalog)return;
  try{validateDefinition(JSON.stringify({name:reportName(),...definition()}));definitionMessage(`Definition valid against the loaded ${workspace} catalog: ${state.visible.length} output fields, ${window.SamTable.query(key).filters.length} filters. No report was run or saved.`);}
  catch(e){definitionMessage(e.message,true);}
 });
 function applyAttributes(keys){
  const refresh=state.ready;state.visible=keys;persistColumns();state.page=1;invalidate();attributeControls();
  if(refresh)generate();
 }
 function saveAttributes(update){
  const name=$('#attribute-set-name').value.trim(),selected=$('#attribute-set').value;
  if(!name||name.length>100){attributeMessage('Enter a set name of 1–100 characters.');return;}
  const keys=state.visible.filter(k=>state.columns.some(c=>c.key===k));
  if(!keys.length){attributeMessage('Select at least one available column.');return;}
  try{
   const sets=attributeSets(),index=sets.findIndex(s=>s.name===selected);
   if(update&&index<0){attributeMessage('Choose an existing set to update.');return;}
   if(sets.some((s,i)=>s.name.toLowerCase()===name.toLowerCase()&&(!update||i!==index))){attributeMessage('That name already exists. Choose the saved set to update it, or enter a new name.');return;}
   if(!update&&sets.length>=50){attributeMessage('You can keep 50 sets per report. Delete a set before adding another.');return;}
   const entry={name,columns:[...new Set(keys)]};if(update)sets[index]=entry;else sets.push(entry);
   localStorage.setItem(attributeKey(),JSON.stringify(sets));attributeControls();$('#attribute-set').value=name;$('#attribute-set-name').value=name;attributeControls();
   attributeMessage(`Attribute set ${update?'updated':'saved'} in this browser for ${workspace}.`);
   $('#attribute-set-dialog').close();
  }catch{attributeMessage('The attribute set was not saved. Check browser storage; existing sets are retained.');}
 }
 $('#attribute-set-open').addEventListener('click',()=>{attributeMessage('');$('#attribute-set-name').value=$('#attribute-set').value;$('#attribute-set-manage').open=false;$('#attribute-set-dialog').showModal();$('#attribute-set-name').focus();});
 $('#attribute-set-close').addEventListener('click',()=>$('#attribute-set-dialog').close());
 $('#attribute-set-cancel').addEventListener('click',()=>$('#attribute-set-dialog').close());
 $('#attribute-set-dialog').addEventListener('close',()=>$('#attribute-set-open').focus());
 function submitAttributes(){saveAttributes(!!$('#attribute-set').value&&$('#attribute-set-name').value.trim()===$('#attribute-set').value);}
 $('#attribute-set-save').addEventListener('click',submitAttributes);
 $('#attribute-set-name').addEventListener('keydown',e=>{if(e.key==='Enter'){e.preventDefault();submitAttributes();}});
 $('#attribute-set-update').addEventListener('click',()=>saveAttributes(true));
 $('#attribute-set').addEventListener('change',()=>{
  try{
   const saved=attributeSets().find(s=>s.name===$('#attribute-set').value);
   $('#attribute-set-name').value=saved?.name||'';attributeControls();if(!saved)return;
   const keys=[...new Set(saved.columns)].filter(k=>state.columns.some(c=>c.key===k));
   if(!keys.length){attributeMessage('None of this set’s columns are available in the current schema. Choose columns and update the set.');return;}
   applyAttributes(keys);
   attributeMessage(keys.length<saved.columns.length?'Applied available columns; some saved fields are no longer in this schema. The saved set is unchanged.':'Attribute set applied. Dates, applications and filters are unchanged.');
  }catch{attributeMessage('The attribute set could not be loaded. Current columns are unchanged.');}
 });
 $('#attribute-set-delete').addEventListener('click',()=>{
  const name=$('#attribute-set').value;if(!name)return;
  try{const sets=attributeSets();localStorage.setItem(attributeKey(),JSON.stringify(sets.filter(s=>s.name!==name)));$('#attribute-set').value='';$('#attribute-set-name').value='';attributeControls();attributeMessage('Attribute set deleted. Current report columns are unchanged.');$('#attribute-set-dialog').close();}
  catch{attributeMessage('The attribute set was not deleted. Check browser storage.');}
 });
 function definition(){return {kind:kind(),apps:[...state.apps],source:$('#report-source').value,sourceKey:source()?{source:source().source,collection:source().collection}:null,time:$('#report-time').value,from:$('#report-from').value,to:$('#report-to').value,outcome:$('#report-outcome').value,compare:kind()==='daily'&&!!$('#compare-period').checked,attribute:$('#report-attribute').value,value:$('#report-attribute-value').value,pageSize:size(),columns:state.visible,query:window.SamTable.query(key)};}
 function copyCriteria(r,prefix){
  const copy=JSON.parse(JSON.stringify(r));
  if($('#'+prefix+'clear-apps').checked)copy.apps=[];
  if($('#'+prefix+'clear-dates').checked){copy.from='';copy.to='';}
  return copy;
 }
 // Code view edits the same declarative criteria as the builder, never executable code.
 let codeSnapshot=null,codeInitial='',codeInitialOptions='';
 const codeOptions=()=>JSON.stringify([!!$('#code-clear-apps').checked,!!$('#code-clear-dates').checked]);
 const codeMessage=(message,failed=false)=>{const el=$('#report-code-status');el.textContent=message;el.className=failed?'notice error-notice':'small-label';};
 function reportStore(){return {raw:JSON.stringify(sharedReports.map(r=>[r.id,r.version])),reports:saved()};}
 async function saveDefinition(entry){
  if(!canManage||!loadedReports)throw Error('An administrator must grant Insights write access before saving.');
  if(saving)throw Error('A report save is already running.');
  entry=validateDefinition(JSON.stringify(entry));
  if([...Object.values(labels),systemName()].some(name=>name.toLowerCase()===entry.name.toLowerCase()))throw Error('System report names are reserved. Use the suggested timestamped name or another copy name.');
  saving=true;saveControls();try{const result=await persistReport(entry);sharedReports.push(result);savedList();$('#saved-report').value=String(sharedReports.length-1);}finally{saving=false;saveControls();}
 }
 function validateDefinition(text){
  if(text.length>100000)throw Error('Report JSON must be under 100,000 characters.');
  let r;try{r=JSON.parse(text);}catch(e){throw Error('Invalid JSON: '+e.message);}
  const object=(v,keys,label)=>{if(!v||typeof v!=='object'||Array.isArray(v))throw Error(label+' must be an object.');for(const k of Object.keys(v))if(!keys.includes(k))throw Error('Unknown '+label+' field: '+k);};
  object(r,['name','kind','apps','source','sourceKey','time','from','to','outcome','compare','attribute','value','pageSize','columns','query'],'report');
  if(typeof r.name!=='string'||!r.name.trim()||r.name.trim().length>100)throw Error('name must contain 1–100 characters.');r.name=r.name.trim();
  if(!Object.hasOwn(labels,r.kind))throw Error('Choose a supported report kind.');
  for(const field of ['source','time','from','to','outcome','attribute','value'])if(typeof r[field]!=='string')throw Error(field+' must be a string.');
  if(!['success','failure','all'].includes(r.outcome))throw Error('outcome must be success, failure or all.');
  if(typeof r.compare!=='boolean')throw Error('compare must be true or false.');
  if(![25,50,100,200].includes(r.pageSize))throw Error('pageSize must be 25, 50, 100 or 200.');
  if(!Array.isArray(r.apps)||r.apps.length>2||r.apps.some(id=>typeof id!=='string'))throw Error('apps must be an array of at most two application IDs.');
  if(r.kind.startsWith('daily')&&r.apps.length&&(r.apps.length!==2||r.apps[0]===r.apps[1]||r.apps.some(id=>!state.catalog.applications.some(a=>a.id===id))))throw Error('Choose two different application IDs from the current workspace catalog, or clear apps for a reusable template.');
  if(!['user-authority','guest-access','portfolio-ownership'].includes(r.kind)&&(r.from!==''||r.to!=='')){
   const dates=[r.from,r.to].map(v=>/^\d{4}-\d{2}-\d{2}$/.test(v)?new Date(v+'T00:00:00Z'):new Date(NaN));
   if(dates.some((d,i)=>!Number.isFinite(d.getTime())||d.toISOString().slice(0,10)!==[r.from,r.to][i])||dates[1]<dates[0]||dates[1]-dates[0]>365*86400000)throw Error('Use valid UTC dates in an inclusive range of at most 366 days.');
  }
  let selectedSource;
  if(r.sourceKey!==null){object(r.sourceKey,['source','collection'],'sourceKey');if(typeof r.sourceKey.source!=='string'||typeof r.sourceKey.collection!=='string')throw Error('sourceKey requires source and collection strings.');selectedSource=state.catalog.sources.find(s=>s.source===r.sourceKey.source&&s.collection===r.sourceKey.collection);}
  if(r.kind==='source'){
   if(!selectedSource)throw Error('sourceKey must identify a source and collection in the current workspace catalog.');
   r.source=String(state.catalog.sources.indexOf(selectedSource));
   if(r.time&&!selectedSource.columns.includes(r.time))throw Error('Unknown source time column: '+r.time);
  }
  if(r.kind==='attribute'){
   const attribute=(state.catalog.attributes||[]).find(a=>JSON.stringify(a.path)===r.attribute);
   if(!attribute)throw Error('attribute must match a collected custom security attribute path.');
   if(r.value&&!(attribute.values||[]).some(v=>String(v)===r.value))throw Error('value must match a collected value for the selected attribute.');
  }
  const columns=availableKeys(r.kind,selectedSource,r.compare);
  if(!Array.isArray(r.columns)||!r.columns.length||r.columns.some(c=>!columns.includes(c))||new Set(r.columns).size!==r.columns.length)throw Error('columns must contain unique, available fields for this report.');
  object(r.query,['filters','sort','direction'],'query');
  if(typeof r.query.sort!=='string'||(r.query.sort&&!columns.includes(r.query.sort)))throw Error('query.sort must be empty or an available report column.');
  if(!['asc','desc'].includes(r.query.direction))throw Error('query.direction must be asc or desc.');
  if(!Array.isArray(r.query.filters)||r.query.filters.length>12)throw Error('Use at most 12 column filters.');
  for(const f of r.query.filters){
   object(f,['column','type','op','value'],'filter');
   if(!columns.includes(f.column))throw Error('Unknown filter column: '+f.column);
   const operators={text:['contains','eq','starts','empty','notempty'],boolean:['eq','empty','notempty'],number:['eq','gt','lt','ge','le','empty','notempty']};
   if(!Object.hasOwn(operators,f.type)||!operators[f.type].includes(f.op))throw Error('Invalid filter type or operator for '+f.column);
   if(typeof f.value!=='string'||f.value.length>1000)throw Error('Filter values must be strings of at most 1,000 characters.');
   if(!['empty','notempty'].includes(f.op)&&(!f.value.trim()||(f.type==='boolean'&&!['true','false'].includes(f.value))||(f.type==='number'&&(f.value.length>100||!/^[-+]?(?:\d+\.?\d*|\.\d+)$/.test(f.value)||!Number.isFinite(Number(f.value))))))throw Error('Invalid '+f.type+' filter value for '+f.column);
  }
  return r;
 }
 let codeChoices=[];
 function filterCodeSchema(){const term=$('#code-schema-search').value.trim().toLowerCase();for(const c of codeChoices)c.label.hidden=!c.key.toLowerCase().includes(term);}
 function codeSchema(){
  codeChoices=[];const host=$('#code-schema-fields');host.replaceChildren();
  try{
   const r=JSON.parse($('#report-code-json').value);
   if(!r||!Object.hasOwn(labels,r.kind)||!Array.isArray(r.columns))throw Error('Choose a report kind and a columns array in the JSON.');
   const selected=state.catalog.sources.find(s=>s.source===r.sourceKey?.source&&s.collection===r.sourceKey?.collection);
   const keys=availableKeys(r.kind,selected,r.compare);
   if(!keys.length)throw Error('Choose a sourceKey from this workspace catalog.');
   for(const key of keys){const label=node('label'),box=node('input');box.type='checkbox';box.value=key;box.checked=r.columns.includes(key);label.append(box,node('span',key));host.append(label);codeChoices.push({label,box,key});}
   $('#code-schema-status').textContent=`${keys.length} available fields. Apply changes only the JSON columns; other criteria stay intact.`;
   $('#code-schema-apply').disabled=false;filterCodeSchema();
  }catch(e){$('#code-schema-status').textContent='Field picker unavailable: '+e.message;$('#code-schema-apply').disabled=true;}
 }
 $('#code-schema-search').addEventListener('input',filterCodeSchema);
 $('#report-code-json').addEventListener('input',codeSchema);
 $('#code-schema-apply').addEventListener('click',()=>{
  try{
   const r=JSON.parse($('#report-code-json').value),keys=codeChoices.filter(c=>c.box.checked).map(c=>c.key);
   if(!keys.length)throw Error('Select at least one output field.');
   r.columns=[...r.columns.filter(k=>keys.includes(k)),...keys.filter(k=>!r.columns.includes(k))];
   $('#report-code-json').value=JSON.stringify(r,null,2);codeSchema();codeMessage('Output fields applied to JSON. Save as new report to keep this copy.');
  }catch(e){codeMessage(e.message,true);}
 });
 function applyDefinition(r){
  for(const [id,k]of [['report-kind','kind'],['report-source','source'],['report-from','from'],['report-to','to'],['report-outcome','outcome'],['report-name','name'],['report-attribute','attribute']])$('#'+id).value=r[k]||'';
  if(r.sourceKey)$('#report-source').value=String(state.catalog.sources.findIndex(s=>s.source===r.sourceKey.source&&s.collection===r.sourceKey.collection));
  sourceTimes();values();$('#report-attribute-value').value=r.value||'';$('#report-time').value=r.time||'';$('#report-size').value=String(r.pageSize||50);$('#compare-period').checked=!!r.compare;state.apps=r.apps||[];picker();mode();setColumns(r.columns);
  window.SamTable.configure(key,state.columns.map(c=>({...c,get:r=>r[c.key]})),[],()=>{},true);window.SamTable.restore(key,r.query||{});
 }
 $('#report-code-open').addEventListener('click',()=>{
  if(!state.catalog)return;
  try{const stored=reportStore();codeSnapshot=stored.raw;codeInitial=JSON.stringify({name:$('#report-name').value.trim(),...definition()},null,2);$('#report-code-json').value=codeInitial;$('#code-clear-apps').checked=$('#report-clear-apps').checked;$('#code-clear-dates').checked=$('#report-clear-dates').checked;codeInitialOptions=codeOptions();codeSchema();codeMessage('Edit criteria, then save a new copy under Saved reports for '+workspace+'. The original stays unchanged.');$('#report-code-dialog').showModal();$('#report-code-json').focus();}catch(e){error(e.message);}
 });
 function closeCode(){if(($('#report-code-json').value!==codeInitial||codeOptions()!==codeInitialOptions)&&!window.confirm('Discard unsaved report JSON changes?'))return;$('#report-code-dialog').close();}
 $('#report-code-close').addEventListener('click',closeCode);$('#report-code-cancel').addEventListener('click',closeCode);
 $('#report-code-dialog').addEventListener('cancel',e=>{e.preventDefault();closeCode();});$('#report-code-dialog').addEventListener('close',()=>$('#report-code-open').focus());
 $('#report-code-format').addEventListener('click',()=>{try{$('#report-code-json').value=JSON.stringify(JSON.parse($('#report-code-json').value),null,2);codeMessage('JSON formatted. Validate to check report criteria.');}catch(e){codeMessage('Invalid JSON: '+e.message,true);}});
 $('#report-code-validate').addEventListener('click',()=>{try{validateDefinition(JSON.stringify(copyCriteria(JSON.parse($('#report-code-json').value),'code-')));codeMessage('Criteria are valid for the current workspace. Empty apps or dates must be selected before running a report that requires them.');}catch(e){codeMessage(e.message,true);}});
 $('#report-code-save').addEventListener('click',async()=>{
  try{const current=definition(),draft=JSON.parse($('#report-code-json').value),r=validateDefinition(JSON.stringify(copyCriteria(draft,'code-')));await saveDefinition(r);applyDefinition({...r,apps:$('#code-clear-apps').checked?current.apps:r.apps,from:$('#code-clear-dates').checked?current.from:r.from,to:$('#code-clear-dates').checked?current.to:r.to});prepareCopy(r.name);$('#report-save-status').textContent='Saved to workspace: '+r.name+'. The original is unchanged. Cleared selections apply when you reopen the saved copy.';$('#report-code-dialog').close();error('');}catch(e){codeMessage(e instanceof SyntaxError?'Invalid JSON: '+e.message:e.message,true);}
 });
 function picker(){const host=$('#app-pickers');host.replaceChildren();const records=state.catalog.applications.map(a=>({kind:'application',id:a.id,name:a.name,app_id:a.app_id,tenant:workspace}));for(let i=0;i<2;i++)host.append(window.DirectoryPicker.create({label:`Application ${i+1}`,kind:'application',tenant:workspace,records,selected:state.apps[i]?[state.apps[i]]:[],onChange:ids=>{state.apps[i]=ids[0]||'';invalidate();}}));}
 function invalidate(){definitionMessage('');state.ready=false;state.controller?.abort();state.sequence++;$('#report-prev').disabled=true;$('#report-next').disabled=true;state.rows=[];$('#report-filters').replaceChildren();$('#report-result').replaceChildren();$('#report-status').textContent='Selection changed. Generate report to refresh the results.';}
 function sourceTimes(){const select=$('#report-time');select.replaceChildren(new Option('No date filter',''));(source()?.searchable_columns||source()?.columns||[]).forEach(k=>select.add(new Option(k,k)));}
 function values(){const a=(state.catalog.attributes||[]).find(a=>JSON.stringify(a.path)===$('#report-attribute').value);$('#report-attribute-value').replaceChildren(new Option('All values',''),...(a?.values||[]).map(v=>new Option(String(v),String(v))));}
 function mode(system=false){const current=['user-authority','guest-access','portfolio-ownership'].includes(kind());$('#report-dates').hidden=current;$('#report-from').disabled=current;$('#report-to').disabled=current;const daily=kind().startsWith('daily');$('#daily-controls').hidden=!daily;$('#compare-period').disabled=kind()!=='daily';$('#source-controls').hidden=kind()!=='source';$('#attribute-controls').hidden=kind()!=='attribute';state.page=1;setColumns(undefined,system);invalidate();}
 function reportQuery(){const q=window.SamTable.query(key),params={from:$('#report-from').value,to:$('#report-to').value,page:String(state.page),page_size:String(size()),columns:JSON.stringify(state.visible),filters:JSON.stringify(q.filters),sort:q.sort,direction:q.direction};if(kind()==='source'){if(!source())throw Error('Select a collected source.');Object.assign(params,{source:source().source,collection:source().collection,time_field:$('#report-time').value});}else Object.assign(params,{kind:kind(),apps:state.apps.join(','),outcome:$('#report-outcome').value,attribute:$('#report-attribute').value,value:kind()==='attribute'?$('#report-attribute-value').value:''});return new URLSearchParams(params);}
 function exportPath(){return '/api/insights/'+(kind()==='source'?'records.csv':'report.csv')+'?'+reportQuery();}
 async function pdfText(response,ticket){
  const limit=8*1024*1024;if(!response.body?.getReader){const text=await response.text();if(text.length>limit)throw Error('PDF is too large. Narrow the report or use CSV.');return text;}
  const reader=response.body.getReader(),decoder=new TextDecoder(),chunks=[];let bytes=0;
  try{while(true){const part=await reader.read();if(part.done)break;if(ticket!==state.sequence)throw Error('Report selection changed.');bytes+=part.value.byteLength;if(bytes>limit)throw Error('PDF is too large. Narrow the report or use CSV.');chunks.push(decoder.decode(part.value,{stream:true}));$('#report-status').textContent=`Preparing PDF · ${Math.ceil(bytes/1024)} KB received…`;}chunks.push(decoder.decode());return chunks.join('');}finally{await reader.cancel();reader.releaseLock();}
 }
 async function exportReport(format){const ticket=state.sequence;error('');const filename=window.SamTable.reportFilename(workspace,reportName(),format);try{
   if(kind()!=='daily'&&format==='csv'){const link=node('a');const q=reportQuery();q.set('report_name',reportName());link.href='/api/insights/'+(kind()==='source'?'records.csv':'report.csv')+'?'+q;link.download=filename;link.click();return;}
   let headings,rows;if(kind()==='daily'){const filtered=window.SamTable.apply(state.rows,state.columns.map(c=>({...c,get:r=>r[c.key]})),window.SamTable.query(key));headings=state.visible.map(k=>pretty[k]||k);rows=filtered.map(r=>state.visible.map(k=>r[k]));}
   else {$('#report-status').textContent='Preparing the complete filtered PDF…';const response=await fetch(exportPath(),{credentials:'same-origin',signal:state.controller?.signal});if(!response.ok)throw Error('Report export failed. Refresh and retry.');const csv=await pdfText(response,ticket);[headings,...rows]=window.SamTable.parseCsv(csv);}
   if(ticket!==state.sequence)return;
   if(format==='pdf'){if(rows.length>5000)throw Error('PDF is limited to 5,000 rows. Narrow the filters or export the full result as CSV.');await window.SamTable.printReport({title:reportName(),filename,context:workspace+' · Complete filtered result',headings,rows});}
   else {const cell=value=>{let text=value==null?'':typeof value==='object'?JSON.stringify(value):String(value);if(/^[\s]*[=+\-@\t\r]/.test(text))text="'"+text;return '"'+text.replaceAll('"','""')+'"';};const contents='\uFEFF'+[headings,...rows].map(row=>row.map(cell).join(',')).join('\r\n');const url=URL.createObjectURL(new Blob([contents],{type:'text/csv;charset=utf-8'})),link=node('a');link.href=url;link.download=filename;link.click();setTimeout(()=>URL.revokeObjectURL(url),1000);}
  }catch(e){if(ticket===state.sequence)error(e.message);}}
 function draw(){const host=$('#report-result');host.replaceChildren();const remote=kind()!=='daily',cols=state.columns.map(c=>({...c,get:r=>r[c.key]}));
  window.SamTable.configure(key,cols,state.rows,()=>{definitionMessage('');state.page=1;if(remote)generate();else draw();},true);
  const filtered=remote?state.rows:window.SamTable.apply(state.rows,cols,window.SamTable.query(key)),rows=remote?filtered:filtered.slice((state.page-1)*size(),state.page*size());
  state.ready=true;
  const table=node('table');table.dataset.tableManual='';const head=node('thead'),line=node('tr');state.visible.forEach(k=>{const th=node('th',pretty[k]||k);th.dataset.columnKey=k;line.append(th);});head.append(line);const body=node('tbody');
  for(const row of rows){const tr=node('tr');for(const k of state.visible){const td=node('td'),v=row[k];if(kind()==='portfolio-ownership'&&k==='application'&&(row.asset_id||row.__asset_id)){const link=node('a',v||row.asset_id||row.__asset_id);link.href='/?'+new URLSearchParams({asset:row.asset_id||row.__asset_id,workspace});link.target='_blank';link.rel='noopener noreferrer';td.append(link);}else if(kind()==='portfolio-ownership'&&['owner_name','owner_email'].includes(k)&&(row.owner_type||row.__owner_type)==='Person'&&(row.owner_id||row.__owner_id)&&window.SamObjects){td.append(window.SamObjects.link({type:'user',id:row.owner_id||row.__owner_id,tenant:workspace,workspace},v||row.owner_id||row.__owner_id));}else if(['destination_name','destination_upn'].includes(k)&&(row.destination_user_id||row.__destination_user_id)&&window.SamObjects){td.append(window.SamObjects.link({type:'user',id:row.destination_user_id||row.__destination_user_id,tenant:'DSUS',workspace:'DSUS'},v||row.destination_user_id||row.__destination_user_id));}else if(['user_name','name','source_upn','current_upn'].includes(k)&&(row.user_id||row.__user_id)&&window.SamObjects){const userWorkspace=row.source_workspace||row.__source_workspace||workspace;td.append(window.SamObjects.link({type:'user',id:row.user_id||row.__user_id,tenant:userWorkspace,workspace:userWorkspace},v||row.user_id||row.__user_id));}else if(k==='application'&&(row.service_principal_id||row.__app_id)&&window.SamObjects){td.append(window.SamObjects.link({type:'application',id:row.service_principal_id||row.__app_id,tenant:workspace,workspace},v||row.service_principal_id||row.__app_id));}else if(k==='ticket_key'&&window.EntraLinks?.jira(v)){const link=node('a','↗');link.href=window.EntraLinks.jira(v);link.target='_blank';link.rel='noopener noreferrer';link.title='Open Jira request (new window)';link.setAttribute('aria-label',link.title);td.append(node('span',v+' '),link);}else{const text=v==null?'Unknown':typeof v==='object'?JSON.stringify(v):String(v);if(text.length>240){const details=node('details'),summary=node('summary',text.slice(0,160)+'…');details.append(summary,node('pre',text));td.append(details);}else td.textContent=text;}tr.append(td);}body.append(tr);}
  table.append(head,body);const wrap=node('div');wrap.className='table-scroll';wrap.append(table);host.append(wrap);window.SamTable.attach(table,key);$('#report-filters').replaceChildren(wrap.previousElementSibling);
  const actions=node('div');actions.className='table-tools';for(const format of ['csv','pdf']){const button=node('button');button.type='button';button.className='button button-quiet';window.SamTable.reportAction(button,format);button.onclick=async()=>{button.disabled=true;await exportReport(format);button.disabled=false;};actions.append(button);}host.append(actions);
  $('#report-prev').disabled=state.page===1;$('#report-next').disabled=remote?!state.more:state.page*size()>=filtered.length;$('#report-page').textContent=`Page ${state.page} · ${rows.length} rows shown · ${remote?'exports include every matching page':filtered.length+' matching daily rows'}`;
 }
 async function generate(){state.ready=false;if(JSON.stringify(schema().map(c=>c.key))!==JSON.stringify(state.columns.map(c=>c.key)))setColumns();state.controller?.abort();state.controller=typeof AbortController==='undefined'?null:new AbortController();const signal=state.controller?.signal,request=++state.sequence;error('');$('#report-result').replaceChildren();$('#report-status').textContent=`Loading up to ${size()} rows…`;$('#report-prev').disabled=true;$('#report-next').disabled=true;
  try{let data;if(kind().startsWith('daily')&&(state.apps.filter(Boolean).length!==2||state.apps[0]===state.apps[1]))throw Error('Select two different application entries.');
   if(kind()==='daily'){const q=new URLSearchParams({from:$('#report-from').value,to:$('#report-to').value,apps:state.apps.join(','),outcome:$('#report-outcome').value});data=await api('/api/insights/daily?'+q,signal);
    if($('#compare-period').checked){const start=new Date(q.get('from')+'T00:00:00Z'),end=new Date(q.get('to')+'T00:00:00Z'),days=Math.round((end-start)/86400000)+1;q.set('from',new Date(start-days*86400000).toISOString().slice(0,10));q.set('to',new Date(start-86400000).toISOString().slice(0,10));const previous=await api('/api/insights/daily?'+q,signal);data.rows=data.rows.map(r=>{const day=new Date(new Date(r.date+'T00:00:00Z')-days*86400000).toISOString().slice(0,10),p=previous.rows.find(p=>p.date===day&&p.app_id===r.app_id);return {...r,comparison_date:day,previous_users:p?.unique_users??null,user_change:r.coverage==='Complete'&&p?.coverage==='Complete'?r.unique_users-p.unique_users:null};});}
   }else data=await api('/api/insights/'+(kind()==='source'?'records':'report')+'?'+reportQuery(),signal);
   if(request!==state.sequence)return;state.rows=data.rows;state.more=data.has_more??(state.page*size()<data.total);$('#report-status').textContent=`${data.scope} ${data.collected_at?'Collected '+new Date(data.collected_at).toLocaleString()+'. ':''}`;draw();
  }catch(e){if(request===state.sequence&&e.name!=='AbortError'){error(e.message);state.rows=[];$('#report-filters').replaceChildren();$('#report-result').replaceChildren();$('#report-status').textContent='Report unavailable. Adjust the selection or refresh.';}}
 }
 $('#report-form').addEventListener('submit',e=>{e.preventDefault();state.page=1;generate();});
 $('#report-kind').addEventListener('change',()=>{$('#saved-report').value='';window.SamTable.configure(key,[],[],()=>{});window.SamTable.restore(key,{});mode(true);prepareCopy();});
 $('#report-source').addEventListener('change',()=>{$('#saved-report').value='';window.SamTable.restore(key,{});sourceTimes();setColumns(undefined,true);invalidate();prepareCopy();});
 $('#report-attribute').addEventListener('change',()=>{values();invalidate();});
 for(const id of ['report-from','report-to','report-outcome','report-time','report-size','report-attribute-value'])$('#'+id).addEventListener('change',()=>{state.page=1;invalidate();});
 $('#compare-period').addEventListener('change',()=>{setColumns();invalidate();});
 $('#report-prev').addEventListener('click',()=>{state.page--;if(kind()==='daily')draw();else generate();});$('#report-next').addEventListener('click',()=>{state.page++;if(kind()==='daily')draw();else generate();});
 $('#save-report').addEventListener('click',async()=>{const name=$('#report-name').value.trim();if(!name||name.length>100){error('Name this report using 1–100 characters before saving.');return;}try{await saveDefinition(copyCriteria({name,...definition()},'report-'));prepareCopy(name);$('#report-save-status').textContent='New copy saved to workspace: '+name+'. The original is unchanged.';error('');}catch(e){error('The report was not saved. '+e.message);}});
 $('#report-migrate').addEventListener('click',async()=>{
  if(saving||!canManage||!loadedReports)return;
  if(!window.confirm('Copy this browser’s saved reports into the shared '+workspace+' workspace? Other workspace readers can see their criteria. Browser originals will be retained.'))return;
  saving=true;saveControls();let copied=0;const failed=[];
  try{await loadReports();if(!canManage)throw Error('Insights write access is no longer granted.');for(const original of unmigrated()){
    try{const definition=validateDefinition(JSON.stringify(original));const result=await persistReport(definition);sharedReports.push(result);copied++;}catch(e){failed.push((original.name||'Unnamed report')+': '+e.message);}
  }$('#report-save-status').textContent=`${copied} reports copied to workspace. ${failed.length} need attention. Browser originals retained.`;error(failed.join('\n'));}
  catch(e){error(e.message);}finally{saving=false;savedList();}
 });
 $('#saved-report').addEventListener('change',()=>{const r=saved()[Number($('#saved-report').value)];if($('#saved-report').value===''||!r)return;applyDefinition(r);prepareCopy(r.name);});
 let initialReport=true;
 async function load(){try{state.catalog=await api('/api/insights/catalog');$('#report-source').replaceChildren(...state.catalog.sources.map((s,i)=>new Option(`${s.label} / ${s.collection}`,String(i))));$('#report-attribute').replaceChildren(...(state.catalog.attributes?.length?state.catalog.attributes.map(a=>new Option(a.label,JSON.stringify(a.path))):[new Option('No collected custom attributes','')]));picker();sourceTimes();values();await loadReports();if(initialReport){initialReport=false;const requested=new URLSearchParams(window.location?.search||'').get('report');if(requested&&Object.hasOwn(labels,requested)){$('#report-kind').value=requested;mode(true);}}setColumns(state.columns.length?state.visible:undefined,true);if(!$('#report-name').value)prepareCopy();}catch(e){error(e.message);savedList();}}
 $('#insights-refresh').addEventListener('click',()=>{invalidate();load();});load();
})();
