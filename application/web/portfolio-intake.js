"use strict";
(() => {
  const {el,button,api,date,dialog,link}=window.SamSetup,host=document.getElementById('portfolio-intake');if(!host)return;
  const $=id=>document.getElementById(id);let selected=null,current=null,polling=false,canManage=false,starting=false,running=false;
  const message=text=>{$('portfolio-quality-message').textContent=text;};
  let settingsVersion=0,settingsLoaded=false,saving=false,saved={},activeRules=null,rulesHash='',activeSchema=null,builtinSchema=null,saveQueue=Promise.resolve();
  function snapshot(){return {...saved,workbook:selected,sheet:$('portfolio-sheet').value.trim(),date_order:$('portfolio-date-order').value||null,skip_blocked_rows:$('portfolio-skip-blocked').checked,group_contracts:$('portfolio-group-contracts').checked};}
  function showSaved(){
    $('portfolio-selected-file').textContent=selected?`${selected.name} · ${selected.web_url} · Updated ${date(selected.modified_at)}`:'No workbook selected. Choose a SharePoint workbook to save its location.';
    $('portfolio-rules-status').textContent=`${activeRules?.Rules?.length??0} rules · ${saved.rules?saved.rules_name||'Imported catalog':'Built-in catalog'} · SHA-256 ${rulesHash}`;
    $('portfolio-schema-status').textContent=`Workbook schema: ${activeSchema?.Id||'Unavailable'} · version ${activeSchema?.Version||'—'} · settings revision ${settingsVersion}`;
    $('portfolio-policy-status').textContent=`Corrections: ${saved.overrides?saved.overrides_name||'Saved workbook corrections':'None'} · Currency policy: ${saved.currency_policy?saved.currency_policy_name||'Saved policy':'None'}`;
  }
  async function loadSettings(){try{const data=await api('/service/api/portfolio-settings');saved=data.settings;settingsVersion=data.version;activeRules=data.active_rules;rulesHash=data.rules_hash;activeSchema=data.active_schema;builtinSchema=data.builtin_schema;selected=saved.workbook||null;$('portfolio-sheet').value=saved.sheet||'Inventory';$('portfolio-date-order').value=saved.date_order||'';$('portfolio-skip-blocked').checked=Boolean(saved.skip_blocked_rows);$('portfolio-group-contracts').checked=saved.group_contracts!==false;settingsLoaded=true;showSaved();$('portfolio-settings-status').textContent=data.recovered_from_assessment?'Recovered the workbook and policies from your latest assessment. Select Save input settings to retain them.':`Saved source settings · ${date(data.updated_at)}${data.updated_by?' · '+data.updated_by:''}. Reconnect to SharePoint to read the workbook.`;controls();}catch(error){$('portfolio-settings-status').textContent=`Unable to load saved settings: ${error.message}`;}}
  function saveSettings(){
    const value=snapshot();saving=true;controls();$('portfolio-settings-status').textContent='Saving workbook location and quality settings…';
    const task=saveQueue.catch(()=>{}).then(async()=>{const data=await api('/service/api/portfolio-settings',{version:settingsVersion,settings:value});settingsVersion=data.version;activeRules=data.active_rules;rulesHash=data.rules_hash;activeSchema=data.active_schema;builtinSchema=data.builtin_schema;showSaved();$('portfolio-settings-status').textContent=`Saved · ${date(data.updated_at)} · ${data.updated_by}`;return data;});
    saveQueue=task;task.catch(error=>{$('portfolio-settings-status').textContent=`Not saved: ${error.message}`;}).finally(()=>{if(saveQueue===task){saving=false;controls();}});return task;
  }
  $('portfolio-save-settings').onclick=()=>saveSettings().catch(()=>{});
  $('portfolio-reload-settings').onclick=loadSettings;
  for(const id of ['portfolio-sheet','portfolio-date-order','portfolio-skip-blocked','portfolio-group-contracts'])$(id).onchange=()=>{if(settingsLoaded)saveSettings().catch(()=>{});};
  function download(name,value){const a=link(name,URL.createObjectURL(new Blob([JSON.stringify(value,null,2)],{type:'application/json'})));a.download=name;a.click();setTimeout(()=>URL.revokeObjectURL(a.href),1000);}
  $('portfolio-manage-rules').onclick=()=>{
    const {body}=dialog('Ingestion rules & policies'),status=el('p'),file=el('input'),editor=el('textarea');
    body.append(el('p',`${saved.rules?saved.rules_name||'Imported catalog':'Built-in catalog'} · ${activeRules?.Rules?.length??0} rules · SHA-256 ${rulesHash}`),el('p','The catalog describes the installed checks. Import a complete supported catalog to update its guidance. Rule IDs and execution modes cannot disable checks; date order, currency policy and workbook corrections control normalization.'));
    file.type='file';file.accept='.json,application/json';file.setAttribute('aria-label','Import rules catalog JSON');editor.value=JSON.stringify(activeRules,null,2);editor.rows=16;editor.className='setup-rules-editor';editor.setAttribute('aria-label','Rules catalog JSON');let filename=saved.rules_name||'portfolio-quality-rules.json';
    file.onchange=async()=>{try{const input=file.files[0];if(!input)return;if(input.size>256000)throw Error('Rules catalog must be 250 KB or smaller.');editor.value=JSON.stringify(JSON.parse((await input.text()).replace(/^\uFEFF/,'')),null,2);filename=input.name;status.textContent='Loaded for review. Save rules to apply this catalog to future assessments.';}catch(error){status.textContent=error.message;}};
    const actions=el('div',undefined,'setup-actions');actions.append(button('Download active rules',()=>download('portfolio-quality-rules.json',activeRules)),button('Save rules',async()=>{const before={...saved};try{saved.rules=JSON.parse(editor.value);saved.rules_name=filename;await saveSettings();status.textContent='Rules saved. Run Validate shaping to create a new assessment using this version.';}catch(error){saved=before;showSaved();status.textContent=error.message;}}),button('Restore built-in rules',async()=>{const before={...saved};try{saved.rules=null;saved.rules_name=null;await saveSettings();editor.value=JSON.stringify(activeRules,null,2);status.textContent='Built-in rules restored for future assessments.';}catch(error){saved=before;showSaved();status.textContent=error.message;}}));
    for(const [key,label]of [['overrides','corrections'],['currency_policy','currency policy']])if(saved[key]){actions.append(button(`Download ${label}`,()=>download(`${key}.json`,saved[key])),button(`Clear ${label}`,async()=>{const before={...saved};try{saved[key]=null;saved[`${key}_name`]=null;await saveSettings();status.textContent=`Saved ${label} cleared for future assessments.`;}catch(error){saved=before;showSaved();status.textContent=error.message;}}));}
    status.setAttribute('role','status');body.append(file,editor,actions,status);
  };
  $('portfolio-manage-schema').onclick=()=>{
    const {body}=dialog('Workbook schema'),status=el('p'),file=el('input'),editor=el('textarea'),preview=el('div');
    body.append(el('p','Map workbook headings and sections to portfolio fields. Preview the selected workbook before saving. Type and normalization choices must match the portfolio field contract; changing this schema does not change previous assessments.'));
    file.type='file';file.accept='.json,application/json';file.setAttribute('aria-label','Import workbook schema JSON');
    editor.value=JSON.stringify(activeSchema,null,2);editor.rows=16;editor.className='setup-rules-editor';editor.setAttribute('aria-label','Workbook schema JSON');
    let filename=saved.input_schema_name||'portfolio-input-schema.json',verified=null,busy=false;
    const fingerprint=()=>JSON.stringify([editor.value,selected,$('portfolio-sheet').value.trim(),settingsVersion]);
    const invalidate=()=>{verified=null;save.disabled=true;preview.replaceChildren();status.textContent='Preview the mapping before saving.';};
    editor.oninput=invalidate;
    file.onchange=async()=>{try{const input=file.files[0];if(!input)return;if(input.size>200000)throw Error('Workbook schema must be 200 KB or smaller.');editor.value=JSON.stringify(JSON.parse((await input.text()).replace(/^\uFEFF/,'')),null,2);filename=input.name;invalidate();}catch(error){invalidate();status.textContent=error.message;}};
    const save=button('Save schema',async()=>{
      if(busy||!verified||verified!==fingerprint()){invalidate();return;}
      const before={...saved};busy=true;save.disabled=true;test.disabled=true;
      try{saved.input_schema=JSON.parse(editor.value);saved.input_schema_name=filename;await saveSettings();verified=null;status.textContent='Schema saved. Select Validate shaping to run a new assessment. Previous assessments retain their original schema.';}
      catch(error){saved=before;showSaved();status.textContent=`Not saved: ${error.message}`;}
      finally{busy=false;test.disabled=false;}
    });save.disabled=true;
    const test=button('Preview mapping',async()=>{
      if(busy)return;if(!selected){status.textContent='Choose a workbook first.';return;}
      busy=true;test.disabled=true;save.disabled=true;verified=null;preview.replaceChildren();status.textContent='Reading workbook headings and checking mappings…';
      const original=fingerprint();
      try{
        if(!window.SamSharePoint.isConnected())await window.SamSharePoint.connect();
        const result=await api('/service/api/portfolio-schema/preview',{version:settingsVersion,schema:JSON.parse(editor.value),drive_id:selected.drive_id,item_id:selected.item_id,etag:selected.etag,sheet:$('portfolio-sheet').value.trim()},window.SamSharePoint.headers());
        if(original!==fingerprint())throw Error('Schema or workbook changed during preview. Preview again.');
        const table=el('table'),head=el('tr');for(const name of ['Portfolio field','Section','Column','Workbook heading','Type'])head.append(el('th',name));table.append(head);
        for(const row of result.mappings){const tr=el('tr');for(const value of [row.field,row.section||'—',row.column??'Not present',row.header||'—',row.type])tr.append(el('td',String(value)));table.append(tr);}
        preview.className='setup-schema-preview';preview.append(table);verified=original;save.disabled=false;
        status.textContent=`Mapping verified · ${result.rows} inventory rows · ${result.layout} · schema SHA-256 ${result.schema.Sha256}. No portfolio data changed.`;
      }catch(error){status.textContent=`Preview failed: ${error.message}`;}
      finally{busy=false;test.disabled=false;}
    });
    const actions=el('div',undefined,'setup-actions');actions.append(button('Download active schema',()=>download('portfolio-input-schema.json',activeSchema)),test,save,button('Load built-in schema',()=>{editor.value=JSON.stringify(builtinSchema,null,2);filename='portfolio-input-schema.json';invalidate();}));
    status.setAttribute('role','status');body.append(file,editor,actions,status,preview);
  };
  let connectionReady=false,checking=false,connecting=false,reloading=false;
  function connectionMessage(text,error=false){const node=$('sharepoint-connection-message');node.textContent=text;node.setAttribute('role',error?'alert':'status');}
  function controls(){
    $('sharepoint-connect').disabled=!canManage||!connectionReady||checking||connecting||reloading;
    $('sharepoint-check').disabled=!canManage||checking||connecting;
    $('sharepoint-browse').disabled=!canManage||!window.SamSharePoint.isConnected()||connecting||reloading;
    $('portfolio-reload-workbook').disabled=!canManage||!settingsLoaded||!selected||!connectionReady||checking||connecting||reloading||saving||starting||running;
    $('portfolio-reload-workbook').textContent=reloading?'Reloading workbook…':'Reload saved workbook';
    $('portfolio-assess').disabled=!canManage||!selected||!settingsLoaded||!window.SamSharePoint.isConnected()||saving||starting||running||reloading||connecting;
    for(const id of ['portfolio-save-settings','portfolio-manage-rules','portfolio-manage-schema'])$(id).disabled=!canManage||!settingsLoaded||saving||starting||running||reloading||connecting;
    $('portfolio-reload-settings').disabled=!canManage||saving||starting||running||reloading||connecting;
    $('portfolio-assessment-history').disabled=starting||running;
    $('portfolio-assess').textContent=starting?'Starting validation…':running?'Validating…':'Validate shaping';
  }
  async function checkConnection(){if(checking||connecting)return;checking=true;connectionReady=false;controls();connectionMessage('Checking SharePoint connection setup…');try{
    const config=await window.SamSharePoint.loadConfig();connectionReady=Boolean(config.configured);
    connectionMessage(connectionReady?(window.SamSharePoint.isConnected()?'SharePoint connected. Browse to choose your workbook.':'Ready to connect. Sign in with the same account you use for this portal.'):'SharePoint setup is incomplete. An administrator must configure the application sign-in callback and delegated access, then deploy the SharePoint client and tenant settings. Select Check connection setup after configuration.',!connectionReady);
  }catch(error){connectionMessage(`Unable to check SharePoint connection setup: ${error.message}`,true);}finally{checking=false;controls();}}
  window.addEventListener('sam-setup-ready',event=>{const wasAllowed=canManage;canManage=event.detail.canManage&&event.detail.tenant==='DSUS';host.hidden=!canManage;controls();if(canManage){history();if(!wasAllowed){loadSettings();checkConnection();}}});
  $('sharepoint-check').onclick=checkConnection;
  $('sharepoint-connect').onclick=async()=>{if(connecting||!connectionReady)return;connecting=true;controls();try{connectionMessage('Connecting to your SharePoint account…');await window.SamSharePoint.connect();if(selected){await refreshSavedWorkbook();}else{connectionMessage('SharePoint connected. Choose the workbook to assess.');window.SamSharePoint.pick(select);}}catch(error){connectionMessage(error.message,true);}finally{connecting=false;controls();}};
  async function refreshSavedWorkbook(){
    const data=await window.SamSharePoint.browse({action:'item',drive:selected.drive_id,item:selected.item_id});
    const item=data.items.find(i=>i.id===selected.item_id&&i.drive_id===selected.drive_id);
    if(!item)throw Error('The saved workbook could not be loaded. Its location and your settings have been retained.');
    await select({...item,item_id:item.id},true);
    connectionMessage('Saved workbook reloaded. Latest file version is ready; select Validate shaping to assess it with your saved rules.');
  }
  $('portfolio-reload-workbook').onclick=async()=>{
    if(!canManage||!settingsLoaded||!selected||reloading||connecting||starting||running||saving)return;
    reloading=true;controls();connectionMessage('Reloading the saved SharePoint workbook…');
    try{
      // Keep connect inside the original click, before any awaited network request.
      if(!window.SamSharePoint.isConnected())await window.SamSharePoint.connect();
      await refreshSavedWorkbook();
    }catch(error){connectionMessage(`Unable to reload saved workbook: ${error.message} Saved location and rules are retained.`,true);}
    finally{reloading=false;controls();}
  };
  $('sharepoint-browse').onclick=()=>{try{window.SamSharePoint.pick(select,selected?.web_url||'');}catch(error){connectionMessage(error.message,true);controls();}};
  async function select(item,requireSave=false){selected={drive_id:item.drive_id,item_id:item.item_id||item.id,name:item.name,web_url:item.web_url||item.webUrl,etag:item.etag,modified_at:item.modified_at};showSaved();controls();if(requireSave)await saveSettings();else await saveSettings().catch(()=>{});}
  async function jsonFile(id){
    const file=$(id).files[0];if(!file)return null;
    if(file.size>256000)throw Error('Correction and currency policy files must be 250 KB or smaller.');
    let value;try{value=JSON.parse((await file.text()).replace(/^\uFEFF/,''));}catch{throw Error(`${file.name} is not valid JSON.`);}
    if(!value||typeof value!=='object'||Array.isArray(value))throw Error(`${file.name} must contain a JSON object.`);
    if('Rules' in value)throw Error('Import a rules catalog in Rules & policies. For reviewed corrections, use Download overrides template from an assessment.');
    if(id==='portfolio-overrides'&&(!Array.isArray(value.Cells)||!/^[a-f\d]{64}$/i.test(value.WorkbookSha256||'')||('NewEntries' in value&&!Array.isArray(value.NewEntries))))throw Error('Use the downloaded overrides template with WorkbookSha256 and Cells for reviewed corrections.');
    return value;
  }
  for(const [id,key]of [['portfolio-overrides','overrides'],['portfolio-currency','currency_policy']])$(id).onchange=async()=>{const before={...saved};try{const value=await jsonFile(id);if(value){saved[key]=value;saved[`${key}_name`]=$(id).files[0].name;showSaved();await saveSettings();}}catch(error){saved=before;showSaved();message(error.message);}};
  $('portfolio-assess').onclick=async()=>{if(!canManage||!settingsLoaded||!selected||starting||running)return;if(!window.SamSharePoint.isConnected()){message('Reconnect SharePoint, then select Validate shaping to read the saved workbook.');return;}starting=true;controls();try{
    await saveSettings();const overrides=saved.overrides||null,currency_policy=saved.currency_policy||null;
    message('Downloading the selected workbook version… Row validation starts after the download.');
    $('portfolio-quality-result').replaceChildren();
    const result=await api('/service/api/portfolio-assessments',{drive_id:selected.drive_id,item_id:selected.item_id,etag:selected.etag,sheet:$('portfolio-sheet').value.trim(),skip_blocked_rows:$('portfolio-skip-blocked').checked,group_contracts:$('portfolio-group-contracts').checked,date_order:$('portfolio-date-order').value||null,overrides,currency_policy,rules:activeRules,settings_version:settingsVersion},window.SamSharePoint.headers());current=result.id;running=true;await refresh();
  }catch(error){message(`Validation could not start: ${error.message}`);}finally{starting=false;controls();}};
  async function history(){try{const data=await api('/service/api/portfolio-assessments'),select=$('portfolio-assessment-history');const old=select.value;select.replaceChildren(el('option','Choose an assessment'));select.firstChild.value='';for(const row of data.rows){const option=el('option',`${date(row.created_at)} · ${row.workbook.name} · ${row.status}`);option.value=row.id;select.append(option);}const first=!current&&!old&&data.rows[0];if(first)current=first.id;select.value=current||old;if(first)await refresh();}catch(error){message(error.message);}}
  $('portfolio-assessment-history').onchange=event=>{current=event.target.value;if(current)refresh();};
  async function refresh(){if(!current||polling||!canManage)return;polling=true;const id=current;try{const result=await api(`/service/api/portfolio-assessments/${id}`);if(id!==current)return;render(result);if(result.status!=='Running')await history();}catch(error){message(error.message);}finally{polling=false;}}
  function render(result){
    running=result.status==='Running';controls();
    const historySelect=$('portfolio-assessment-history');let option=Array.from(historySelect.options).find(item=>item.value===result.id);
    if(!option){option=el('option');option.value=result.id;historySelect.append(option);}
    option.textContent=`${date(result.created_at)} · ${result.workbook?.name||'Workbook'} · ${result.status}`;historySelect.value=result.id;
    const target=$('portfolio-quality-result');target.replaceChildren();message(`${result.status} · ${result.message||'Assessing workbook. No portfolio data has changed.'}`);
    const report=result.report,progress=report?.Progress;
    target.append(el('p',`${result.workbook?.name||'Workbook'} · Started ${date(result.created_at)} · Last update ${date(result.updated_at||result.created_at)}`));
    if(progress){
      const section=el('section',undefined,'setup-findings');section.setAttribute('aria-label','Validation progress');
      section.append(el('strong',progress.Stage),el('p',`${progress.RowsProcessed??0} of ${progress.RowsDiscovered??'unknown'} inventory rows assessed · ${progress.RulesLoaded??'Unknown'} rules loaded · ${progress.RulesWithFindings??0} rules with findings`),el('p',progress.Message||''));
      section.append(el('small','Rules apply where relevant. Loaded rules and rules with findings are not counts of executed checks.'));
      if(running&&progress.RowsDiscovered>0){const meter=el('progress');meter.max=progress.RowsDiscovered;meter.value=progress.RowsProcessed||0;meter.setAttribute('aria-label','Inventory rows assessed');meter.style.display='block';meter.style.marginTop='0.5rem';section.append(meter);}
      target.append(section);
    }
    if(running){message(`Validation running · ${progress?.Stage||'Starting quality engine'} · Updates every 3 seconds.`);return;}
    if(!report?.Summary)return;
    if(result.status==='Blocked'){
      const findings=(report.Findings||[]).filter(f=>f.Severity==='Blocker');
      message(report.Summary?.Rows===0?'Validation blocked before inventory rows could be assessed. No portfolio data changed.':'Validation found blockers. Review the findings below; no portfolio data changed.');
      const section=el('section',undefined,'setup-findings'),list=el('ul');section.setAttribute('aria-label','Validation blockers');section.append(el('h3','What needs attention'));
      for(const finding of findings.slice(0,5)){
        const item=el('li'),scope=[finding.Row>0?`Row ${finding.Row}`:'Workbook',finding.Field].filter(Boolean).join(' · ');
        item.append(el('strong',`${scope}: ${finding.Message||finding.Code}`));
        if(finding.Resolution)item.append(el('p',finding.Resolution));
        list.append(item);
      }
      if(!findings.length)list.append(el('li',result.message||'Open the quality report for the blocking findings.'));
      section.append(list);if(findings.length>5)section.append(el('p',`${findings.length-5} additional blockers are listed in the quality report.`));target.append(section);
    }
    const admission=report.Admission;
    if(admission){
      target.append(el('p',`${admission.EligibleRows} eligible rows · ${admission.NewIdentityRows} new identity rows · ${admission.RuleCorrectedRows} rule-corrected rows · ${admission.ConflictRows} unresolved conflict rows`));
      if(result.status==='Blocked'&&admission.CanSkipConflicts&&!result.options?.skip_blocked_rows){
        target.append(button('Skip unresolved rows and validate again',async()=>{
          $('portfolio-skip-blocked').checked=true;
          try{await saveSettings();await $('portfolio-assess').onclick();}catch(error){message(`Unable to save skip setting: ${error.message}`);}
        }));
        target.append(el('p','Validates the currently selected workbook with saved rules and corrections before excluding unresolved conflicts. Existing portfolio entries are retained.'));
      }
    }
    const summary=el('div',undefined,'setup-grid');for(const [key,value]of Object.entries(report.Summary||{})){if(typeof value==='number')summary.append(el('p',`${key.replace(/([a-z])([A-Z])/g,'$1 $2')}: ${value.toLocaleString()}`));}target.append(summary);
    const actions=el('div',undefined,'setup-actions'),reportURL=`/service/api/portfolio-assessments/${result.id}/report`;
    actions.append(button('View quality report',()=>{const {body}=dialog('Portfolio quality report'),frame=el('iframe',undefined,'setup-report'),open=link('Open report in a new window',reportURL);open.target='_blank';open.rel='noopener';body.append(open);frame.title='Portfolio quality findings and applied rules';frame.setAttribute('sandbox','allow-scripts allow-downloads');frame.src=reportURL;body.append(frame);}));
    const html=link('Download HTML report',reportURL);html.download='portfolio-quality-report.html';html.className='button button-quiet';actions.append(html);
    if(report.InputSchema){target.append(el('p',`Assessment schema: ${report.InputSchema.Id} · version ${report.InputSchema.Version} · settings revision ${report.InputSchema.SettingsVersion??'CLI'} · SHA-256 ${report.InputSchema.Sha256}`));const schemaLink=link('Download schema used',`/service/api/portfolio-assessments/${result.id}/files/input-schema.json`);schemaLink.className='button button-quiet';actions.append(schemaLink);}
    if(report.Rules)target.append(el('p',`Assessment rules: ${report.Rules.Count} · SHA-256 ${report.Rules.Sha256}. Saved settings apply to the next assessment.`));
    for(const [name,label]of [['quality-rules.json','Download rules used'],['resolution-plan.json','Download rule resolutions'],['overrides-template.json','Download overrides template']]){const a=link(label,`/service/api/portfolio-assessments/${result.id}/files/${name}`);a.className='button button-quiet';actions.append(a);}
    if(report.ImportSelection?.SkippedRowsFile){const skipped=link('Download skipped rows and reasons',`/service/api/portfolio-assessments/${result.id}/files/skipped-rows.json`);skipped.className='button button-quiet';actions.append(skipped);}
    if(result.artifact_hash){const json=link('Download shaped JSON',`/service/api/portfolio-assessments/${result.id}/artifact`);json.className='button button-quiet';actions.append(json);}
    if(result.status==='Ready')actions.append(button('Import reviewed result',()=>confirmImport(result),'button button-primary'));target.append(actions);
    const selection=report.ImportSelection;if(selection)target.append(el('p',`${selection.EligibleRows??0} rows eligible · ${selection.SkippedRows??0} rows excluded. Rules and corrections were applied before exclusions. Review the quality report before importing.`));
  }
  function confirmImport(result){const {d,body}=dialog('Import reviewed portfolio'),message=el('p');body.append(el('p',`Import ${result.workbook.name} using this assessment's validated JSON. Existing portfolio management decisions are retained. If the source portfolio has changed since assessment, you must assess again.`));if(result.options.skip_blocked_rows)body.append(el('p',`${result.report?.ImportSelection?.SkippedRows??0} unresolved rows were excluded after rules and corrections. They remain listed in the quality report; their existing portfolio records are retained.`));const actions=el('div',undefined,'setup-actions'),save=button('Import reviewed result',async()=>{save.disabled=true;message.textContent='Importing…';try{await api(`/service/api/portfolio-assessments/${result.id}/publish`,{artifact_hash:result.artifact_hash});d.close();await refresh();await window.SamSetup.refresh?.();}catch(error){message.textContent=error.message;save.disabled=false;}},'button button-primary');message.setAttribute('role','status');actions.append(save,button('Cancel',()=>d.close()));body.append(message,actions);}
  setInterval(()=>{if(!document.hidden&&!host.hidden&&host.offsetParent!==null&&!$('service-panel-setup').hidden)refresh();},3000);
})();
