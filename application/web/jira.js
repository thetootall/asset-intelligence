(() => {
  'use strict';
  if (window.SamCollector?.target) return;
  const $=id=>document.getElementById(id), el=(tag,text,cls)=>{const n=document.createElement(tag);if(text!==undefined)n.textContent=text;if(cls)n.className=cls;return n;};
  const setup=$('service-panel-setup'), collection=$('service-panel-collection');
  if(!setup || !collection)return;
  let state=null,loaded=false,busy=false;
  const card=el('section',undefined,'card'),heading=el('div',undefined,'card-heading'),body=el('div',undefined,'card-body');
  heading.append(el('h2','Jira · Vendor and guest access requests'));card.append(heading,body);collection.append(card);
  const message=el('p');message.id='jira-message';message.setAttribute('role','status');
  const summary=el('p',undefined,'small-label'),actions=el('div',undefined,'heading-actions');
  const validate=el('button','Validate Jira connection','button button-quiet'),collect=el('button','Collect SVR requests','button button-primary'),refresh=el('button','Refresh','button button-quiet');
  for(const b of [validate,collect,refresh])b.type='button';
  const guests=el('button','Collect SDHC guest access','button button-primary');guests.type='button';
  const guestEvidence=el('a','View guest access evidence','button button-quiet');guestEvidence.href='/service/sources?source=sdhc_guests&collection=Records';
  const guestReport=el('a','Open Insights','button button-quiet');guestReport.href='/insights';
  const source=el('a','View SVR evidence','button button-quiet');source.href='/service/sources?source=svr&collection=Records';
  actions.append(collect,guests,refresh,source,guestEvidence,guestReport);body.append(message,summary,actions);
  const details=el('details'),detailsTitle=el('summary','Connection checks and filter preview'),history=el('div');details.append(detailsTitle,validate,history);body.append(details);
  const configCard=el('section',undefined,'card'),configHeading=el('div',undefined,'card-heading'),form=el('form',undefined,'card-body');
  configHeading.append(el('h2','Jira connection · DSUS'));configCard.id='jira-connection-settings';configCard.append(configHeading,form);const configuration=el('details',undefined,'card setup-history');configuration.append(el('summary','Jira connection settings'),configCard);(document.getElementById('setup-source-panels')||setup).append(configuration);
  form.append(el('p','Store the API token using Setup-JiraSvrConnectivity.ps1. This form stores only connection settings and a Key Vault reference. No schedule is created.','small-label'));
  const fields={};
  for(const [name,label,placeholder] of [['site','Jira site','https://your-site.atlassian.net'],['email','API-token account email',''],['cloud_id','Cloud ID (for scoped API tokens)',''],['filter_id','Saved filter ID (use this or JQL)',''],['jql','JQL (leave empty when using a saved filter)',''],['vault_name','Key Vault name',''],['secret_name','Secret name',''],['fields','Custom-field overrides (JSON, optional)','{"vendor":"customfield_12345"}']]) {
    const labelNode=el('label',label,'form-field'),input=el(name==='jql'||name==='fields'?'textarea':'input');input.name=name;input.id=`jira-${name}`;input.placeholder=placeholder;input.maxLength=name==='jql'?10000:2000;if(input.tagName==='INPUT')input.type=name==='email'?'email':'text';labelNode.append(input);form.append(labelNode);fields[name]=input;
  }
  const save=el('button','Save connection settings','button button-primary');save.type='submit';form.append(save);
  const date=s=>s?new Date(s).toLocaleString():'Not yet';
  async function api(path='',body){const r=await fetch(`/service/api/jira${path}`,{credentials:'same-origin',...(body!==undefined?{method:'POST',headers:{'Content-Type':'application/json','X-Requested-With':'software-asset-manager'},body:JSON.stringify(body)}:{})});const data=await r.json();if(!r.ok)throw Error(data.error||'Jira operation failed');return data;}
  function render(){
    const c=state.connection?.configuration,check=state.checks?.[0],active=state.runs?.some(r=>['Queued','Running'].includes(r.status)),checking=check&&['Queued','Running'].includes(check.status);
    message.textContent=!state.configured?'Configure the Jira connection in Setup & imports.':active?'Jira collection running · open collection history for progress.':'Jira configured · start collection directly. Connection failures are reported on the run; a separate test is optional.';
    message.className='small-label';
    const observation=state.source?.observation?.metrics||{};
    summary.textContent=c?`${c.site} · ${c.filter_id?'Filter '+c.filter_id:'Configured JQL'} · Last attempt: ${date(state.source?.last_attempt_at)} · Last success: ${date(state.source?.last_success_at)} · Matched: ${observation.matched_request_count??'Unknown'} · Accepted: ${observation.request_count??'Unknown'}${state.source?.last_error?' · '+state.source.last_error:''}`:'';
    for(const input of Object.values(fields))input.disabled=!state.can_manage;
    validate.disabled=!state.can_manage||busy||!state.configured||checking||!state.job_configured;collect.disabled=!state.can_manage||busy||!state.configured||active||!state.job_configured;guests.disabled=collect.disabled;save.disabled=!state.can_manage||busy||active||checking;
    if(!loaded){for(const [key,input]of Object.entries(fields))input.value=key==='fields'?JSON.stringify(c?.fields||{},null,2):c?.[key]||'';loaded=true;}
    history.replaceChildren();
    if(c){const link=el('a','Open configured Jira filter');link.href=c.site.replace(/\/$/,'')+'/issues/?'+(c.filter_id?'filter='+encodeURIComponent(c.filter_id):'jql='+encodeURIComponent(c.jql));link.target='_blank';link.rel='noopener noreferrer';history.append(link);}
    if(check){history.append(el('p',`Last check: ${date(check.created_at)} · ${check.status}`));if(check.result?.resolved_jql)history.append(el('p',`Resolved JQL: ${check.result.resolved_jql}`));if(check.result?.fields)history.append(el('p',`Field mapping: ${Object.entries(check.result.fields).map(([k,v])=>k+' = '+v).join(' · ')}`));
      if(check.result?.empty)history.append(el('p','The filter is reachable but the sample is empty. A full collection will reconcile filter membership.'));
      const rows=check.result?.sample||[];if(rows.length)evidenceTable('jira-dsus-preview',['Request','Vendor','Business unit','Assessment','Derived owner'],rows.map(row=>['SvrRequestKey','VendorName','BusinessUnit','AssessmentType','Owner'].map(key=>row[key])));
    }
    if(state.runs?.length){history.append(el('p','Latest 10 Jira collection runs','small-label'));evidenceTable('jira-dsus-runs',['Started','Status','Stage','Message'],state.runs.map(run=>[date(run.created_at),run.status,run.stage,run.message]));}
  }
  function evidenceTable(key,headers,rows){
    const table=el('table'),thead=el('thead'),head=el('tr'),tbody=el('tbody');table.setAttribute('data-table-manual','true');
    for(const title of headers)head.append(el('th',title));thead.append(head);table.append(thead,tbody);history.append(table);
    const draw=()=>{const filtered=window.SamTable?.configure(key,headers,rows,draw)||rows;tbody.replaceChildren();for(const values of filtered){const row=el('tr');for(const value of values)row.append(el('td',value||'Unknown'));tbody.append(row);}window.SamTable?.attach(table,key);};draw();
  }
  async function load(){state=await api();render();}
  async function action(work){busy=true;if(state)render();let failure='';try{await work();await load();}catch(e){failure=e.message;}finally{busy=false;if(state)render();if(failure){message.textContent=failure;message.className='notice error-notice';}}}

  form.addEventListener('submit',event=>{event.preventDefault();action(async()=>{const c={...state?.connection?.configuration,...Object.fromEntries(Object.entries(fields).map(([k,n])=>[k,n.value.trim()]))};c.fields=JSON.parse(c.fields||'{}');for(const k of ['cloud_id','filter_id','jql'])if(!c[k])c[k]=null;await api('',{version:state?.connection?.version||0,configuration:c});loaded=false;});});
  validate.addEventListener('click',()=>action(()=>api('/test',{})));refresh.addEventListener('click',()=>load().catch(e=>{message.textContent=e.message;}));
  function start(source){return action(async()=>{const r=await fetch('/service/api/delta',{method:'POST',credentials:'same-origin',headers:{'Content-Type':'application/json','X-Requested-With':'software-asset-manager'},body:JSON.stringify({sources:[source]})});const data=await r.json();if(!r.ok)throw Error(data.error||'Could not start Jira collection');location.assign('/service?tenant=DSUS&source='+encodeURIComponent(source));});}
  collect.addEventListener('click',()=>start('svr'));guests.addEventListener('click',()=>start('sdhc_guests'));
  load().catch(e=>{message.textContent=e.message;});setInterval(()=>{if(!busy && !document.hidden)load().catch(e=>{message.textContent=`Jira status unavailable: ${e.message}`;});},10000);
})();
