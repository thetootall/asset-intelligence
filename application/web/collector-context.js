"use strict";
(() => {
  const params = new URLSearchParams(location.search);
  const code = (params.get('tenant') || 'DSUS').toUpperCase();
  const target = code !== 'DSUS';
  const base = `/service/api/tenants/${encodeURIComponent(code)}`;
  const $ = id => document.getElementById(id);
  const node = (tag, text, cls) => { const el = document.createElement(tag); if(text !== undefined) el.textContent = text; if(cls) el.className = cls; return el; };
  let latest = null, pending = false, shapingVersion = '';
  const labels = {'intune_endpoint_analytics':'Endpoint Analytics & user experience','teams_call_analytics':'Teams Call Analytics',svr:'Software Vendor Requests',sdhc_guests:'SDHC guest access',entra_devices:'Entra devices',jamf_devices:'Jamf computers',intune_devices:'Intune devices',defender_devices:'Defender devices',defender_identity_logons:'Defender identity authentication',defender_identity_queries:'Defender directory queries (LDAP)',defender_peripherals:'Observed USB peripherals',defender_software_evidence:'Binary execution evidence',defender_cloud_apps:'Defender for Cloud Apps',defender_endpoint:'Defender for Endpoint',shadow_ai:'Defender Cloud Apps and Endpoint (separate jobs)',enterprise:'Enterprise applications',users:'Directory users',groups:'Directory groups',assignments:'Application assignments',provisioning:'Provisioning',packages:'Access packages',governance:'Governance',access:'Application activity',m365:'Microsoft 365',entra_soa:'Entra user / group SoA',exchange_soa:'Exchange SoA'};
  const explorerUrl = source => `/insights/explorer?${new URLSearchParams({source,workspace:code})}`;
  // Adapt tenant evidence to the shared source table/map contract. No root status fetch.
  function sourceCatalog(data) {
    const sources=(data.supported_sources||[]).map(id=>{
      const retained=(data.retained||[]).find(row=>row.id===id)||{};
      const contract=(data.contracts||[]).find(row=>row.id===id)||{};
      const shape=(data.shaping||[]).find(row=>row.id===id)||contract;
      return {...retained,id,label:labels[id]||id,kind:'live',origin:`${code} · Live collection`,enabled:retained.enabled!==false,
        health:retained.last_error?'Failed':retained.status||'Not collected',collection_status:retained.status,
        last_success_at:retained.live_checkpoint,record_count:retained.record_count??null,report_summary:retained.report_summary,error:retained.last_error,
        tenant:code,shape,dependencies:shape.dependencies||contract.dependencies||[],explorer_url:explorerUrl(id)};
    });
    const nodes=[{id:'directory',label:`${code} · Microsoft Entra`,kind:'upstream',subtitle:'Directory and reporting APIs'}];
    const edges=[];
    for(const source of sources) {
      nodes.push({id:source.id,source_id:source.id,label:source.label,count:source.record_count,unit:'records',status:source.health});
      const dependencies=source.dependencies.filter(id=>sources.some(item=>item.id===id));
      for(const from of dependencies)edges.push({from,to:source.id,label:'Accepted prerequisite'});
      const upstream=source.id.startsWith('defender_')?'defender':['intune_devices','intune_endpoint_analytics'].includes(source.id)?'intune':source.id==='teams_call_analytics'?'teams':source.id==='exchange_soa'?'exchange':['svr','sdhc_guests'].includes(source.id)?'jira':'directory';
      if(!nodes.some(n=>n.id===upstream))nodes.push({id:upstream,label:{defender:'Microsoft Defender',intune:'Microsoft Intune',teams:'Microsoft Teams',exchange:'Exchange Online',jira:'Jira'}[upstream],kind:'upstream'});
      if(source.id!=='governance')edges.push({from:upstream,to:source.id,label:'Source API'});
    }
    for(const [id,label,source] of [['users','Tenant users','users'],['apps','Tenant applications','enterprise'],['m365','M365 reporting','m365']]) {
      if(!sources.some(item=>item.id===source))continue;
      nodes.push({id:`view-${id}`,label,kind:'workspace',url:`/integration?${new URLSearchParams({tenant:code})}#${id}`});
      edges.push({from:source,to:`view-${id}`,label:'Accepted tenant evidence'});
    }
    return {sources,dependencies:{nodes:sources.length?nodes:[],edges}};
  }
  function panel(open) {
    $('collector-status-panel').hidden=!open;
    $('collector-status').setAttribute('aria-expanded',String(open));
    (open ? $('collector-status-panel') : $('collector-status')).focus();
  }
  function status(state, message) {
    $('collector-status').className=`collector-status is-${state}`;
    const label=state==='running'?'Running':state==='error'?'Error':'Idle';
    $('collector-status-label').textContent=label;
    $('collector-status').setAttribute('aria-label',`${code} collector ${label.toLowerCase()}. View status and run history`);
    $('collector-status').title=`${code} · ${label} · View run history`;
    $('collector-status-message').textContent=message;
  }
  function history(data) {
    const runs=data.runs||[], readiness=data.readiness||{}, activeRuns=runs.filter(run=>['Queued','Running'].includes(run.status)), active=activeRuns[0];
    const testing=['Queued','Running'].includes(readiness.connectivity?.status);
    const failure=runs[0]?.status==='Failed'||readiness.connectivity?.status==='Failed';
    status(active||testing?'running':failure?'error':'idle',active?`${activeRuns.length} active jobs · ${activeRuns.filter(r=>r.status==='Running').length} running · ${activeRuns.filter(r=>r.status==='Queued').length} queued`:testing?'Connectivity check in progress':failure?(runs[0]?.status==='Failed'?runs[0].message:readiness.connectivity.message)||'The latest operation failed. Review its details below.':'No collection is running.');
    const host=$('collector-run-history'),scroll=host.scrollTop;host.replaceChildren();
    host.append(node('h3','Current and recent runs'));
    if(!runs.length)host.append(node('p','No collection runs yet.'));
    for(const run of runs) {
      const card=node('article',undefined,'collector-run');
      const link=node('button',`${run.job_label||run.job_group||'Collection'} · ${new Date(run.created_at).toLocaleString()} · ${run.status}`,'text-button');link.type='button';
      link.onclick=()=>{const select=$('delta-runs');select.value=run.id;select.dispatchEvent(new Event('change'));document.dispatchEvent(new CustomEvent('service:tab',{detail:'collection'}));panel(false);};
      const end=run.completed_at?new Date(run.completed_at).getTime():Date.now(),seconds=Math.max(0,Math.floor((end-new Date(run.created_at).getTime())/1000));
      card.append(link,node('p',`${(run.sources||[]).join(', ')} · ${run.stage||run.status} · ${Math.floor(seconds/60)}m ${seconds%60}s`),node('p',run.message||''));host.append(card);
    }
    host.scrollTop=scroll;
  }
  async function post(path, body) {
    const response = await fetch(base + path, {method:'POST', headers:{'Content-Type':'application/json','X-Requested-With':'software-asset-manager'}, body:JSON.stringify(body)});
    const value = await response.json(); if(!response.ok) throw Error(value.error || 'Collector request failed'); return value;
  }
  async function action(path, body) {
    pending = true; update(latest);
    try { const result = await post(path, body); $('collector-readiness').textContent = `Requested ${result.test_id || result.run_id}. Waiting for worker status…`; }
    catch(error) { status('error',error.message); }
    finally { pending = false; }
  }
  function update(data) {
    if(!data) return;
    latest = data;
    history(data);
    if(!target) {$('collector-readiness').textContent='DSUS uses the configured platform workload identity. Select M365 alongside directory sources to collect its usage and licensing evidence.';return;}
    const readiness = data.readiness || {}, active = (data.runs || []).some(run => ['Queued','Running'].includes(run.status));
    const testing = ['Queued','Running'].includes(readiness.connectivity?.status);
    $('collector-readiness').textContent = `${readiness.can_collect ? 'Ready to collect' : 'Connectivity validation required'}${readiness.can_collect && readiness.last_successful_at ? ' · Recent successful collection '+new Date(readiness.last_successful_at).toLocaleString() : readiness.tested_at ? ' · Tested '+new Date(readiness.tested_at).toLocaleString() : ''}${readiness.connectivity?.message ? ' · '+readiness.connectivity.message : ''}`;
    $('collector-test').hidden = false; $('collector-test').disabled = data.can_collect !== true || pending || active || testing;
    $('collector-initial').hidden = (data.runs || []).length > 0;
    $('collector-initial').disabled = data.can_collect !== true || pending || active || !readiness.can_collect || !data.job_configured;
    $('collector-config').textContent = `Directory: ${data.tenant.directory_id} · Application: ${data.tenant.client_id} · Configuration ${data.tenant.configuration_version}. Standard directory shaping; no DSUS custom attributes.`;
    window.SamSourceHealth?.updateTenant(data);
    window.SourceDependencies?.updateTenant(data);
    const version=JSON.stringify(data.shaping);
    if(version !== shapingVersion) {
      shapingVersion=version;
      const shapes = $('collector-shaping'); shapes.replaceChildren();
      for(const shape of data.shaping || []) {
        const section = node('details', undefined, 'card service-shaping');
        section.append(node('summary',`${shape.id} · ${shape.collection}`),node('p',shape.shaping),node('p',`Identity key: ${shape.key}`));
        for(const endpoint of shape.graph_endpoints || []) section.append(node('p',endpoint));
        for(const [label,path] of [['Accepted evidence (JSON)',shape.rows],['Export evidence (CSV)',shape.export]]) {
          const link=node('a',label,'button button-quiet');link.href=path;link.target='_blank';link.rel='noopener';section.append(link);
        }
        shapes.append(section);
      }
    }
    $('admin-content').hidden = false; $('admin-content').setAttribute('aria-busy','false');
    $('status-checked').textContent = `${code} · Updated ${new Date().toLocaleTimeString()}`;
  }
  window.SamCollector = {target, code, get latest(){return latest;}, sourceCatalog, explorerUrl, deltaBase:target ? `${base}/delta` : '/service/api/delta', update, error:error=>status('error',`Status unavailable: ${error.message}. Displayed run history may be stale.`), source:params.get('source')};
  $('collector-status').onclick=()=>panel($('collector-status-panel').hidden);
  $('collector-status-close').onclick=()=>panel(false);
  document.addEventListener('keydown',event=>{if(event.key==='Escape'&&!$('collector-status-panel').hidden)panel(false);});
  document.addEventListener('click',event=>{if(!$('collector-status-panel').hidden&&!$('collector-status-panel').contains(event.target)&&!$('collector-status').contains(event.target)){$('collector-status-panel').hidden=true;$('collector-status').setAttribute('aria-expanded','false');}});
  if(target) {
    $('page-title').textContent = `Collection Service · ${code}`;
    for (const id of ['legacy-imports','portfolio-intake','setup-history']) $(id).hidden=true;
    $('service-tab-setup').textContent='Setup & imports';
    $('dependency-explorer').href=explorerUrl('');
    $('collector-test').onclick=()=>action('/connectivity',{});
    $('collector-initial').onclick=()=>action('/delta',{initial:true,sources:[...$('delta-sources').querySelectorAll('input:checked')].map(i=>i.value).filter(s=>['entra_soa','exchange_soa'].includes(s))});
    $('refresh-status').onclick=()=>location.reload();
  }
  $('collector-tenant').onchange = event => {
    const url = new URL(location.href); url.searchParams.set('tenant',event.target.value); url.searchParams.delete('source'); location.assign(url);
  };
  // Selection is an administrative control context, never a switched member workspace.
  fetch('/api/tenants').then(async response=>{const data=await response.json();if(!response.ok)throw Error(data.error || 'Cannot load collector tenants');return data;}).then(data=>{
    for(const tenant of data.tenants || []) if(tenant.status === 'Ready') {
      const option=node('option',`${tenant.name} · ${tenant.code}`);option.value=tenant.code;$('collector-tenant').append(option);
    }
    $('collector-tenant').value=code;
    if($('collector-tenant').value !== code) throw Error(`Tenant ${code} is unavailable. Select a ready tenant.`);
  }).catch(error=>{status('error',error.message);});
})();
