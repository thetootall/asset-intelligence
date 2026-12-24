(() => {
  'use strict';
  const $ = id => document.getElementById(id);
  const node = (tag, text, cls) => { const el = document.createElement(tag); if (text !== undefined) el.textContent = text; if (cls) el.className = cls; return el; };
  let canCollect = false;
  let rendered = '', changesLoaded = '', changesPending = '', changesRequest = 0, followLatest = true;
  let nightlyRendered = '';
  let selected = '', after = 0, next = 0, busy = false, timer, initialized = false;
  let currentRun = null, previousChangeRun = null, collectorReady = true, hasBaseline = true;
  let supportedSources = [], retainedSources = [], plannedSources = [], activeRuns = [], jobConfigured = false, starting = false, planning = false;
  const processingOrder = ['enterprise','users','groups','assignments','provisioning','packages','governance','access','m365','svr','sdhc_guests','entra_devices','intune_devices','defender_devices','jamf_devices','defender_identity_logons','defender_identity_queries','defender_peripherals','defender_software_evidence','defender_cloud_apps','defender_endpoint','intune_endpoint_analytics','teams_call_analytics'];
  const authoritySources=['entra_soa','exchange_soa'];
  const scenarios=[
    {id:'entra',label:'Entra',description:'Users, groups and activity, then Entra and Exchange authority',sources:['users','groups','access','entra_soa','exchange_soa']},
    {id:'m365',label:'M365',description:'Microsoft 365 usage and licensing',sources:['m365']},
    {id:'identity',label:'Identity',description:'Authentication and directory query observations, including LDAP',sources:['defender_identity_logons','defender_identity_queries']},
    {id:'devices',label:'Devices',description:'Entra, Intune, Defender, configured Jamf inventory and USB activity',sources:['entra_devices','intune_devices','defender_devices','defender_peripherals']},
    {id:'binary',label:'Binary execution evidence',description:'Observed binary executions; nightly runs follow Devices, Jira and M365',sources:['defender_software_evidence']},
    {id:'apps',label:'Apps',description:'Entra apps, assignments, provisioning, packages, governance and Defender for Cloud Apps',sources:['enterprise','assignments','provisioning','packages','governance','defender_cloud_apps']},
    {id:'endpoint',label:'Defender for Endpoint',description:'Endpoint network observations; nightly runs follow binary evidence',sources:['defender_endpoint']},
    {id:'jira',label:'Jira',description:'SVR and SDHC guest access',sources:['svr','sdhc_guests']},
    {id:'endpoint-experience',label:'Endpoint Analytics & user experience',description:'On-demand Intune endpoint experience scores',sources:['intune_endpoint_analytics']},
    {id:'call-analytics',label:'Teams Call Analytics',description:'On-demand Microsoft Graph call-record aggregates',sources:['teams_call_analytics']}
  ];
  const sourceLabels={'intune_endpoint_analytics':'Endpoint Analytics & user experience','teams_call_analytics':'Teams Call Analytics',svr:'SVR',sdhc_guests:'SDHC guest access',entra_devices:'Entra devices',jamf_devices:'Jamf computers',intune_devices:'Intune devices',defender_devices:'Defender devices',defender_identity_logons:'Defender identity authentication',defender_identity_queries:'Defender directory queries (LDAP)',defender_peripherals:'Observed USB peripherals',defender_software_evidence:'Binary execution evidence',defender_cloud_apps:'Defender for Cloud Apps',defender_endpoint:'Defender for Endpoint',shadow_ai:'Legacy combined Defender collection',entra_soa:'Entra user / group SoA',exchange_soa:'Exchange SoA'};
  const ordered = sources => [...new Set(sources)].sort((a,b)=>{
    const rank=id=>authoritySources.includes(id)?processingOrder.length+1+authoritySources.indexOf(id):processingOrder.includes(id)?processingOrder.indexOf(id):processingOrder.length;
    return rank(a)-rank(b);
  });
  function runLink(id,label,tab) {
    const button=node('button',label,'button button-quiet');button.type='button';
    button.addEventListener('click',()=>{selected=id;followLatest=false;rendered='';after=0;if(tab)document.dispatchEvent(new CustomEvent('service:tab',{detail:tab}));showRun().catch(error);});
    return button;
  }
  function activeJobs() {
    const host=$('delta-active-jobs');host.hidden=!activeRuns.length;
    host.replaceChildren(...activeRuns.map(run=>{
      const card=node('article',undefined,'delta-job');
      const button=node('button',`${run.job_label||run.job_group||'Collection'} · ${run.stage==='Waiting'?'Waiting':run.status}`,'text-button');button.type='button';
      button.addEventListener('click',()=>{selected=run.id;followLatest=false;after=0;$('delta-runs').value=selected;showRun().catch(error);});
      const waitingSource=run.waiting_for?.source;
      const waitingMessage=waitingSource?run.message.replaceAll(waitingSource,sourceLabels[waitingSource]||waitingSource):run.message;
      card.append(button,node('div',run.stage==='Waiting'?waitingMessage:`${sourceLabels[run.source_id]||run.source_id||'Preparing'}${run.total?` · ${count(run.processed)} of ${count(run.total)}`:''}`,'small-label'));
      if(run.waiting_for?.run_id)card.append(runLink(run.waiting_for.run_id,'View prerequisite job'));
      return card;
    }));
  }
  function feedback(message) { $('delta-feedback').textContent=message; $('delta-feedback').hidden=!message; }
  function nightlySchedule(data) {
    const host=$('delta-nightly');if(!host)return;
    const signature=JSON.stringify([data?.enabled,data?.scenarios,data?.slots,Math.floor(Date.now()/60000)]);
    if(signature===nightlyRendered)return;nightlyRendered=signature;
    host.hidden=!data?.enabled && !data?.slots?.length;
    host.replaceChildren();if(host.hidden)return;
    const zones=[...new Set(data.scenarios.map(s=>s.timezone||'America/Chicago'))];
    const zoneLabel=zones.length===1?(zones[0]==='America/Chicago'?'Central time':zones[0]):'Per-job timezones';
    const summary=node('summary',`Nightly collection · ${data.enabled?'Enabled':'Paused'} · ${zoneLabel}`);
    host.append(summary);
    const list=node('div',undefined,'delta-active-jobs');
    for(const scenario of data.scenarios) {
      const slot=data.slots.find(s=>s.scenario===scenario.id);
      const timezone=slot?.definition?.schedule?.timezone||scenario.timezone||'America/Chicago';
      const start=slot?.not_before?new Date(slot.not_before).toLocaleTimeString('en-US',{timeZone:timezone,hour:'numeric',minute:'2-digit'}):scenario.schedule?`${scenario.schedule.at} + ${scenario.schedule.delay_minutes} min`:`${scenario.hour}:00 AM`;
      const parents=scenario.parents || (scenario.parent?[scenario.parent]:[]);
      const timing=parents.length?`After ${parents.map(id=>data.scenarios.find(s=>s.id===id)?.label || id).join(', ')} ${parents.length===1?'succeeds':'succeed'}`:start;
      const tone=slot?.status==='Succeeded'?'complete':slot?.status==='Failed'?'failed':slot?.status==='Running'?'running':'waiting';
      const card=node('article',undefined,`delta-job nightly-job ${tone}`);
      const started=slot?.created_at?new Date(slot.created_at):null;
      const minutes=started?Math.max(0,Math.floor(((slot.completed_at?new Date(slot.completed_at):new Date())-started)/60000)):null;
      const actual=started?started.toLocaleTimeString('en-US',{timeZone:timezone,hour:'numeric',minute:'2-digit'}):timing;
      const runtime=node('div',`${actual}${minutes==null?'':` (runtime: ${minutes} min)`}`,'small-label');
      runtime.title='Central time. Elapsed time from job creation to completion, including queues and pauses.';
      card.append(node('strong',scenario.label),runtime);
      if(started && parents.length)card.append(node('div',timing,'small-label'));
      if(slot) {
        card.append(node('div',`${slot.day} · ${slot.status}`,'small-label'));
        if(slot.message)card.append(node('div',slot.message,slot.message.startsWith('Could not queue')?'notice error-notice':'small-label'));
        if(slot.run_id) {
          const totals=slot.changes || {}, changes=node('span',undefined,'delta-source-changes');
          const added=Number(totals.Added||0), removed=Number(totals.Removed||0), changed=Number(totals.Changed||0);
          changes.title=`${count(added)} added · ${count(removed)} removed · ${count(changed)} changed${totals.NotObserved?` · ${count(totals.NotObserved)} not observed (retained)`:''}`;
          changes.setAttribute('aria-label',changes.title);changes.setAttribute('role','group');
          changes.append(node('span','('),node('span',`+${count(added)}`,'delta-added'),node('span',', '),node('span',`−${count(removed)}`,'delta-removed'),node('span',', '),node('span',count(changed),'delta-changed'),node('span',')'));
          card.append(changes,runLink(slot.run_id,'View run'));
        }
      }
      list.append(card);
    }
    host.append(list);
    if(data.slots.some(s=>s.status==='Failed'||s.status==='Cancelled'||s.status==='Skipped'||s.message?.startsWith('Could not queue')))host.open=true;
  }
  function controls() {
    const locked=!canCollect || starting;
    $('delta-source-fieldset').disabled=locked;
    $('delta-clear').disabled=locked;
    $('delta-scenario-toggle').disabled=locked;
    if(locked)closeScenarios();
    $('delta-controls').className='delta-controls'+(locked?' is-locked':'');
    for(const input of $('delta-sources').querySelectorAll('input'))input.disabled=locked;
    $('delta-start').disabled=locked || !jobConfigured || !collectorReady || !hasBaseline || planning || ![...$('delta-sources').querySelectorAll('input:checked')].some(i=>!authoritySources.includes(i.value));
    $('delta-start').title=!canCollect?'Read-only collection access':locked?'Starting collection':!jobConfigured?'Worker unavailable':!collectorReady?'Test collector connectivity first':!hasBaseline?'Start initial live ingestion first':planning?'Checking source selection':'Start live delta sync';
  }
  function sourceCards() {
    const run=currentRun?.run, selectedSources=run?.sources || plannedSources;
    const requested=run?.requested_sources || [...$('delta-sources').querySelectorAll('input:checked')].map(i=>i.value);
    $('delta-source-summary').replaceChildren(...ordered([...supportedSources,...selectedSources,...(currentRun?.enhancements||[]).map(j=>j.source_id)]).map(id=>{
      const job=currentRun?.enhancements?.find(j=>j.source_id===id);
      const source=job?.source || currentRun?.sources?.find(s=>s.source_id===id), retained=retainedSources.find(s=>s.id===id);
      const included=!!job || selectedSources.includes(id) || (!run && requested.includes(id));
      const running=job?['Queued','Running'].includes(job.status):included && run?.source_id===id && ['Queued','Running'].includes(run?.status);
      const failed=job?job.status==='Failed':included && run?.source_id===id && run?.status==='Failed';
      const reused=currentRun?.run?.reused_sources?.[id];
      const status=reused?'Reused prerequisite':source?.committed?'Completed':failed?'Failed':running?'Running':job?job.status:included?(run?.status==='Cancelled'?'Cancelled':'Waiting'):'Not selected';
      const tone=reused||source?.committed?'complete':failed?'failed':running?'running':'waiting';
      const card=node('li',undefined,`delta-source-card ${tone}`), heading=node('div',undefined,'delta-source-heading');
      heading.append(node('strong',sourceLabels[id]||id),node('span',status,'delta-source-state'));
      if(source?.committed && id!=='m365') {
        const totals={Added:0,Removed:0,Changed:0};
        for(const change of (job?.counts || currentRun?.counts || [])) {
          if(change.source_id===id && Object.hasOwn(totals,change.change_type))totals[change.change_type]+=Number(change.count);
        }
        const changes=node('span',undefined,'delta-source-changes');
        changes.setAttribute('role','group');
        changes.setAttribute('aria-label',`${count(totals.Added)} added, ${count(totals.Removed)} removed, ${count(totals.Changed)} changed`);
        changes.title=`${count(totals.Added)} added · ${count(totals.Removed)} removed · ${count(totals.Changed)} changed`;
        changes.append(node('span','('),node('span',`+${count(totals.Added)}`,'delta-added'),node('span',', '),node('span',`−${count(totals.Removed)}`,'delta-removed'),node('span',', '),node('span',count(totals.Changed),'delta-changed'),node('span',')'));
        heading.append(changes);
      }
      if(included&&!requested.includes(id)&&!authoritySources.includes(id))heading.append(node('span','Prerequisite','delta-source-prerequisite'));
      const summary=retained?.report_summary;
      const reportRecords=summary?.user_profiles!=null && summary?.subscriptions!=null ? Number(summary.user_profiles)+Number(summary.subscriptions) : null;
      const checked=id==='m365' ? (reportRecords!=null ? `${count(reportRecords)} retained records` : 'No accepted record count') : source ? `${count(source.checked)} / ${count(source.discovered)} ${units[id] || 'objects'} checked` : retained?.record_count!=null ? `${count(retained.record_count)} retained records` : 'No accepted count';
      card.append(heading,node('div',checked,'delta-source-count'));
      const details=node('div',undefined,'delta-source-details');
      if(failed)details.append(node('p',job?.message || run?.message || retained?.last_error || 'Read failed; previous evidence retained.','notice error-notice'));
      if(running)details.append(node('p',!job&&run?.stage==='Committing'?`Saving evidence · ${count(run.processed)} of ${count(run.total)} saved`:job?.message || run?.message || 'Reading source evidence','small-label'));
      if(!included && retained?.last_error) {
        const issue=node('span','Previous collection issue','small-label');
        issue.title=retained.last_error;issue.tabIndex=0;
        issue.setAttribute('aria-label',`Previous collection issue: ${retained.last_error}`);
        details.append(issue);
      }
      if(authoritySources.includes(id) || job) {
        heading.title='Separate job after successful prerequisite collection.';
        const stats=source?.record_progress;
        if(stats?.users!=null)details.append(node('small',`${count(stats.users)} users · ${count(stats.groups)} groups`,'delta-source-retained'));
        if(id==='entra_soa' && stats?.unknown>0)details.append(node('small',`${count(stats.unknown)} records with unknown authority — sync behavior not found`,'delta-source-retained'));
        if(stats?.mailboxes_read!=null)details.append(node('small',`${count(stats.mailboxes_read)} mailboxes read · ${count(stats.matched_mailboxes)} matched users · ${count(stats.unlinked_mailboxes)} mailboxes without a directory ID · ${count(stats.unknown)} users with unknown Exchange authority`,'delta-source-retained'));
        if(job?.run_id) {
          const actions=node('div',undefined,'delta-source-actions');
          actions.append(runLink(job.run_id,'View stages'),runLink(job.run_id,'View changes','changes'));
          if(failed){const retry=node('button','Resume unfinished step','button button-quiet');retry.type='button';retry.disabled=!canCollect||activeRuns.some(r=>r.id===job.run_id&&r.status==='Running')||!collectorReady;retry.addEventListener('click',async()=>{try{await api(`/${job.run_id}/retry`,{});feedback('Enhancement resume requested.');}catch(e){error(e);}await refresh();});actions.append(retry);}
          details.append(actions);
        }
      }
      if(id==='m365') {
        const summary=retained?.report_summary;
        if(summary){
          details.append(node('small',`${count(summary.user_profiles)} user profiles · ${count(summary.subscriptions)} subscription records · Latest accepted evidence`,'delta-source-retained'));
          const reports=node('ul',undefined,'delta-m365-reports');reports.setAttribute('aria-label','Microsoft 365 services');
          for(const [key,label] of [['exchange','Exchange'],['onedrive','OneDrive'],['teams','Teams'],['licensing','Licensing']]){
            const capability=summary.capabilities?.find(c=>c.id===key), available=capability?.status==='Available';
            const row=node('li'),link=node('a',undefined,'delta-m365-report');
            link.textContent=`${label}: ${available?count(summary[key==='licensing'?'subscriptions':key])+' records':capability?.status||'Not collected'}`;
            const params=new URLSearchParams({source:'m365',collection:key==='licensing'?'Subscriptions':'UserMetrics'});
            link.href=window.SamCollector?.target ? `/integration?${new URLSearchParams({tenant:window.SamCollector.code,platform:key})}#m365` : '/service/sources?'+params;row.append(link);reports.append(row);
          }details.append(reports);
        }
      }
      if(id!=='m365' && source && retained?.record_count!=null)details.append(node('small',`${count(retained.record_count)} ${id.startsWith('defender_')?'published':'retained'} records`,'delta-source-retained'));
      if(failed && id.startsWith('defender_') && source?.checked>0)details.append(node('small',`${count(source.checked)} saved ${id==='defender_cloud_apps'?'app':id==='defender_devices'?'device':id==='defender_software_evidence'?'day/device-bucket':'daily'} partitions available for resume`,'delta-source-retained'));
      if(details.childNodes.length)card.append(details);
      const progressAt=(running||failed) ? (job ? job.updated_at : run?.updated_at) : null;
      const updatedAt=progressAt || retained?.source_completed_at;
      if(updatedAt){
        const time=node('time',`${progressAt?'Updated':'Last completed'} ${new Date(updatedAt).toLocaleString()}`,'delta-source-updated');
        time.setAttribute('datetime',updatedAt);
        time.title=progressAt?'Last saved job progress':'Last successfully completed source collection';
        card.append(time);
      }
      if(source?.deferred_parent_ids?.length)card.append(node('small',`${count(source.deferred_parent_ids.length)} new parents deferred`));
      return card;
    }));
  }
  const count = value => value==null?'Unknown':Number(value).toLocaleString();
  const units = {'intune_endpoint_analytics':'experience records','teams_call_analytics':'call aggregates',entra_devices:'Entra devices',jamf_devices:'Jamf computers',intune_devices:'Intune devices',defender_devices:'Defender devices',defender_identity_logons:'Defender identity authentication',defender_identity_queries:'Defender directory queries (LDAP)',defender_peripherals:'USB activity intervals',defender_software_evidence:'binary day/device-bucket partitions',defender_cloud_apps:'app stream records',defender_endpoint:'daily slices',packages:'access packages',users:'directory users',groups:'groups',enterprise:'enterprise apps',assignments:'service principals',provisioning:'service principals',governance:'governed resources',access:'application activity projections',entra_soa:'directory authority records',exchange_soa:'user authority records'};
  function closeScenarios(){ $('delta-scenarios').hidden=true;$('delta-scenario-toggle').setAttribute('aria-expanded','false'); }
  async function selectScenario(scenario){
    if($('delta-scenario-toggle').disabled)return;
    for(const input of $('delta-sources').querySelectorAll('input'))input.checked=scenario?.sources.includes(input.value) || (scenario?.id==='devices' && input.value==='jamf_devices' && supportedSources.includes('jamf_devices')) || false;
    closeScenarios();
    const unavailable=scenario?.sources.filter(id=>!supportedSources.includes(id)) || [];
    feedback(unavailable.length?`Unavailable in this workspace: ${unavailable.map(id=>sourceLabels[id]||id).join(', ')}.`:'');
    controls();await preview();
  }
  async function api(path, body, background=false) {
    if (window.SamCollector?.target && body && path === '') body = { ...body, initial:false };
    const response = await fetch(`${window.SamCollector?.deltaBase || '/service/api/delta'}${path}`, { credentials: 'same-origin', samBackground:background===true, ...(body ? {method:'POST', headers:{'Content-Type':'application/json','X-Requested-With':'software-asset-manager'}, body:JSON.stringify(body)} : {}) });
    const data = await response.json(); if (!response.ok) throw new Error(data.error || `Request failed (${response.status})`); return data;
  }
  function error(e) { feedback(e.message); }
  function sourceOptions(sources) {
    $('delta-scenarios').replaceChildren(...scenarios.map(scenario=>{
      const button=node('button',undefined,'delta-scenario-option');button.type='button';button.dataset.scenario=scenario.id;
      button.append(node('strong',scenario.label),node('span',scenario.description));
      button.disabled=!scenario.sources.some(id=>sources.includes(id));
      button.addEventListener('click',()=>selectScenario(scenario).catch(error));return button;
    }));
    $('delta-sources').replaceChildren(...sources.map(source => { const label=node('label',undefined,'admin-checkbox'); const input=node('input'); input.type='checkbox'; input.value=source; input.checked=window.SamCollector?.source ? (window.SamCollector.source===source || (window.SamCollector.source==='shadow_ai' && ['entra_devices','defender_cloud_apps','defender_endpoint'].includes(source))) : !['svr','sdhc_guests','shadow_ai','jamf_devices','intune_devices','defender_devices','defender_identity_logons','defender_identity_queries','defender_peripherals','defender_software_evidence','defender_cloud_apps','defender_endpoint','intune_endpoint_analytics','teams_call_analytics'].includes(source)&&!authoritySources.includes(source);input.addEventListener('change',()=>{controls();preview().catch(error);}); label.append(input,node('span',sourceLabels[source]||(source==='sdhc_guests'?'SDHC guest access':source))); return label; }));
    for(const label of $('delta-sources').children) {
      const input=label.children[0];
      if(authoritySources.includes(input.value)) {
        label.children[1].textContent=input.value==='entra_soa'?'Entra authority enhancement':'Exchange authority enhancement';
        label.title='Runs as a separate job after successful collection. Configure Entra and Exchange permissions separately.';
        input.title=label.title;
        input.setAttribute('aria-description',label.title);
      }
    }
    for (const source of sources) { const option=node('option',source); option.value=source; $('delta-source-filter').append(option); }
  }
  let previewVersion=0, cancellingRun=null;
  function recovery(data) {
    const panel=$('delta-recovery');panel.replaceChildren();
    const run=data.run;
    if(!window.SamCollector?.target && canCollect && (run.status==='Failed' || (run.status==='Queued' && run.stage!=='Launching'))) {
      const cancel=node('button','Cancel inactive job','button button-quiet');cancel.type='button';cancel.disabled=cancellingRun===run.id;
      cancel.setAttribute('aria-label','Cancel this inactive collection job');
      cancel.addEventListener('click',async()=>{
        if(cancellingRun || cancel.disabled || selected!==run.id || currentRun?.run.id!==run.id)return;
        const reason=window.prompt('Cancel this job? It cannot be resumed. Published data and run history are kept. Enter a reason (1–400 characters):')?.trim();
        if(!reason)return;
        if([...reason].length>400){feedback('The cancellation reason must be at most 400 characters.');return;}
        cancellingRun=run.id;cancel.disabled=true;followLatest=false;
        let message;
        try{await api(`/${run.id}/cancel`,{reason});message='Job cancelled. Published data and job history were kept.';}
        catch(e){message=e.message;}
        finally{cancellingRun=null;cancel.disabled=false;}
        await refresh();
        if(selected===run.id)feedback(message);
      });
      panel.append(cancel);
    }
    if(run.status==='Cancelled')panel.append(node('h3','Cancelled job'),node('p',run.message));
    if(data.parent_run)panel.append(node('h3','Authority enhancement'),node('p','This job has its own status. Its parent collection remains successful.'),runLink(data.parent_run,'View successful parent collection'));
    if(data.run.status==='Failed') {
      panel.append(node('h3','Failure and recovery'),node('p',data.run.message));
      const source=(data.sources || []).find(s=>s.source_id===data.run.source_id);
      panel.append(node('p',authoritySources.includes(data.run.source_id)?`${count(source?.checked)} / ${count(source?.discovered)} authority records checked. The complete authority read must succeed before evidence is accepted. Resume unfinished run retries an incomplete read; previous accepted evidence remains available.`:`${count(source?.checked || 0)} successful ${data.run.source_id || 'source'} partitions saved. After correcting the reported issue, choose Resume unfinished run. Committed sources are skipped and verified saved partitions are reused; an input-generation or integrity conflict requires a new run.`));
    }
    for(const source of data.sources || []) {
      const deferred=source.deferred_parent_ids || [], missing=source.committed ? [] : source.missing_parent_ids || [];
      const ids=deferred.length ? deferred : missing;if(!ids.length)continue;
      panel.append(node('h3',`${source.source_id}: ${count(ids.length)} applications ${deferred.length ? 'deferred to the next delta' : 'outside the accepted enterprise snapshot'}`));
      panel.append(node('p',deferred.length ? 'This stage processes the accepted enterprise snapshot. These newly discovered IDs will be collected by an enterprise-first delta when you next select this source.' : 'The directory changed between stages. Resume can defer new parents without discarding saved work. Existing downstream evidence or changed prerequisites remain blocking checks.'));
      const list=node('ul');for(const id of ids.slice(0,50)) {
        const item=node('li'), href=window.EntraLinks?.href('application',id,source.tenant_id);
        if(href){const link=node('a',id);link.href=href;link.target='_blank';link.rel='noopener noreferrer';item.append(link);}else item.textContent=id;
        list.append(item);
      }panel.append(list);
      if(ids.length>50)panel.append(node('p',`Showing the first 50 of ${count(ids.length)} IDs; the run detail API contains the full list.`));
    }
    const unresolvedCount=(data.sources || []).reduce((n,s)=>n+Number(s.unresolved_reference_count || 0),0);
    if(unresolvedCount) {
      panel.append(node('h3',`${count(unresolvedCount)} unresolved data flags — source facts accepted, enrichment incomplete`));
      panel.append(node('p','Related objects or event identifiers are missing. Unsupported enrichment remains unknown. The next sync refreshes applicable prerequisites; missing event identifiers remain source-attribution warnings for review.'));
      const list=node('ul');
      for(const issue of data.unresolved_references || []) {
        const item=node('li'), source=(data.sources || []).find(s=>s.source_id===issue.SourceId);
        item.append(node('strong',`${issue.SourceId} · ${issue.ObjectName || issue.ObjectId}: `));
        const type=issue.DependencySource==='groups'?'group':issue.DependencySource==='enterprise'?'application':issue.DependencySource==='users'?'user':null;
        const href=type && window.EntraLinks?.href(type,issue.DependencyObjectId,source?.tenant_id);
        if(href){const link=node('a',`${issue.DependencySource} ${issue.DependencyObjectId}`);link.href=href;link.target='_blank';link.rel='noopener noreferrer';item.append(link);}else item.append(node('span',`${issue.DependencySource}: ${issue.DependencyObjectId || "identifier not supplied"}`));
        item.append(node('p',`${issue.Reason} · Source object: ${issue.ObjectId}`));list.append(item);
      }
      panel.append(list);
      if(unresolvedCount>(data.unresolved_references || []).length) panel.append(node('p','Showing the first 200 references for this run. Each source’s raw Metadata collection contains its complete unresolved-reference list.'));
    }
    panel.hidden=!panel.childNodes.length;
  }
  async function preview() {
    const version=++previewVersion, sources=[...$('delta-sources').querySelectorAll('input:checked')].map(i=>i.value);
    if(!sources.length){plannedSources=[];planning=false;$('delta-plan').hidden=true;controls();sourceCards();return;}
    planning=true;controls();
    try {
      const data=await api('/plan?'+new URLSearchParams({sources:sources.join(',')}));
      if(version!==previewVersion)return;
      plannedSources=ordered(data.sources);
      const added=data.sources.filter(s=>!sources.includes(s));
      $('delta-plan').textContent=[added.length?`Also required: ${added.join(', ')}`:'',data.enhancements?.length?`After success: ${data.enhancements.join(', ')} (separate jobs)`:''].filter(Boolean).join('. ');
      $('delta-plan').hidden=!$('delta-plan').textContent;
      sourceCards();
    } finally {if(version===previewVersion){planning=false;controls();}}
  }
  async function showChanges(background=false) {
    if (!selected) return;
    const gridKey='changes:'+selected,columns=[['source_id','Source'],['change_type','Change'],['name','Object'],['object_id','Field differences / object ID']].map(([key,label])=>({key,label,type:'text',get:r=>r[key]}));
    window.SamTable?.configure(gridKey,columns,[],()=>{after=0;showChanges().catch(error);},true);
    const grid=window.SamTable?.query(gridKey);
    const query=new URLSearchParams({offset:String(after),source:$('delta-source-filter').value,kind:$('delta-kind-filter').value,q:$('delta-search').value});
    if(grid){query.set('filters',JSON.stringify(grid.filters));query.set('sort',grid.sort);query.set('direction',grid.direction);}
    const requested=selected, key=JSON.stringify([requested,query.toString(),currentRun?.run.updated_at,currentRun?.run.status,currentRun?.counts]);
    if(key===changesLoaded||key===changesPending)return;
    changesPending=key;const request=++changesRequest;
    let data;
    try {data=await api(`/${requested}/changes?${query}`,undefined,background);} finally {if(changesPending===key)changesPending='';}
    if(requested!==selected||request!==changesRequest)return;
    changesLoaded=key;
    next=data.next_after || 0;
    const signature=selected+query.toString()+currentRun?.run.status+data.rows.map(r=>r.id).join(',');if(signature===rendered)return;rendered=signature;
    $('delta-changes').replaceChildren(...data.rows.map(change=> {
      const row=node('tr'); const before=change.before_data, current=change.after_data;
      const name=(current || before)?.DisplayName || (current || before)?.PrincipalDisplayName || change.object_id;
      row.append(node('td',change.source_id),node('td',change.change_type),node('td',name));
      const detail=node('details');detail.append(node('summary',change.object_id));
      const fields=new Set([...Object.keys(before || {}),...Object.keys(current || {})]);
      for (const field of fields) {if (JSON.stringify(before?.[field])===JSON.stringify(current?.[field])) continue;const block=node('div');block.append(node('strong',field),node('pre',`Before: ${JSON.stringify(before?.[field] ?? null,null,2)}\nAfter: ${JSON.stringify(current?.[field] ?? null,null,2)}`));detail.append(block);}
      const cell=node('td'); cell.append(detail);row.append(cell);return row;
    }));
    window.SamTable?.attach($('delta-changes').closest('table'),gridKey);
    $('delta-next').disabled=!next;
    const completed=currentRun?.run.status==='Succeeded', hasChanges=currentRun?.counts.some(c=>c.count>0);
    $('delta-change-note').textContent=data.rows.length ? `Showing ${data.rows.length} committed changes. Expand an object for field differences.` : completed && !hasChanges ? 'This run completed successfully and found no source-record differences. Earlier changes remain in their original run; use the run selector or View previous run with changes.' : hasChanges ? 'No changes match these filters. Clear the filters or return to the first page.' : currentRun?.run.status==='Failed' ? 'No changes were accepted for this view. Review the failed stage in Collection; previous accepted evidence remains available.' : 'Collection is still in progress. Changes appear after validation and acceptance.';
  }
  async function showRun(background=false) {
    if (!selected) return;
    const requested=selected, data=await api(`/${requested}`,undefined,background);
    if(requested!==selected)return;
    currentRun=data;const run=data.run, completed=run.status==='Succeeded';
    const totals={Added:0,Changed:0,Removed:0};for(const c of data.counts)totals[c.change_type]+=Number(c.count);
    const differences=totals.Added+totals.Changed+totals.Removed;
    previousChangeRun=data.previous_change_run;
    $('delta-previous-changes').hidden=!previousChangeRun;
    const unresolvedCount=(data.sources || []).reduce((n,s)=>n+Number(s.unresolved_reference_count || 0),0);
    const outcome=(completed ? differences ? `Completed — ${count(differences)} source-record changes accepted` : 'Completed — no differences found' : run.status==='Failed' ? 'Collection stopped — review the failed stage' : run.status==='Cancelled' ? 'Cancelled — previously accepted data retained' : 'Collection in progress')+(unresolvedCount ? ` · ${count(unresolvedCount)} unresolved data flags` : '');
    const enhancementOutcome=data.enhancements?.length?` · SoA steps: ${data.enhancements.filter(j=>j.status==='Succeeded').length} completed, ${data.enhancements.filter(j=>j.status==='Failed').length} failed, ${data.enhancements.filter(j=>j.status==='Cancelled').length} cancelled, ${data.enhancements.filter(j=>!['Succeeded','Failed','Cancelled'].includes(j.status)).length} pending`:'';
    const scopeVersions=Object.entries(run.configuration?.profiles||run.collector_scopes||{}).map(([source,profile])=>`${sourceLabels[source]||source}: scope v${profile.version}${profile.connector?`, connection v${profile.connector.version}`:''}`).join(' · ');
    $('delta-outcome').textContent=outcome+enhancementOutcome+(scopeVersions?` · ${scopeVersions}`:'');
    let configuration=document.getElementById('delta-job-configuration');
    if(!configuration){configuration=node('details');configuration.id='delta-job-configuration';$('delta-outcome').after(configuration);}
    configuration.replaceChildren(node('summary','Job configuration JSON'),node('pre',JSON.stringify(run.configuration||{schema_version:1,legacy:true,sources:run.sources,m365_periods:run.m365_periods},null,2)));
    $('delta-changes-context').textContent=`${new Date(run.created_at).toLocaleString()} · ${run.sources.join(', ')} · ${outcome}`;
    sourceCards();
    const stages=['Queued','Dependencies','Enumerating','Enriching','Hydrating','Staging','Validating','Committing','Completed'];
    const index=stages.indexOf(run.stage==='Reconciling' ? 'Enumerating' : run.stage);
    $('delta-stage-track').replaceChildren(...stages.map((stage,i)=>node('li',stage,i<index ? 'done' : i===index ? (run.status==='Failed' ? 'failed' : 'current') : '')));
    const bar=$('delta-progress-bar');bar.hidden=completed || run.status==='Cancelled' || run.total===0;bar.max=Math.max(1,run.total);bar.value=run.processed;
    $('delta-progress').textContent=completed ? `Finished ${new Date(run.completed_at).toLocaleString()}. ${run.message}.` : run.status!=='Failed'&&run.stage==='Committing' ? `${sourceLabels[run.source_id]||run.source_id||'Collection'} · Saving evidence · ${count(run.processed)} of ${count(run.total)} saved` : `${run.status} · ${sourceLabels[run.source_id] || run.source_id || 'Selected sources'} · ${run.stage}${run.total ? ` · ${count(run.processed)}/${count(run.total)}` : ''} · ${run.message}`;
    if(run.status==='Failed')feedback(run.message || 'Collection failed; inspect the source details and worker log.');
    recovery(data);
    $('delta-events').replaceChildren(...data.events.map(e=>node('li',`${new Date(e.created_at).toLocaleString()} · ${e.source_id || ''} · ${e.stage}: ${e.message}`)));
    $('delta-counts').textContent=`${count(totals.Added)} added · ${count(totals.Changed)} updated · ${count(totals.Removed)} removed${completed ? '' : ' · accepted so far'}`;
    $('delta-retry').disabled=!canCollect || !collectorReady || !['Failed','Running','Queued'].includes(run.status);
    $('delta-retry').hidden=['Succeeded','Cancelled'].includes(run.status);
    await showChanges(background);
  }
  async function refresh(background=false) {
    if (busy) return;
    if(document.hidden){clearTimeout(timer);timer=setTimeout(()=>refresh(true),30000);return;}
    busy=true;
    try {
      const data=await api('',undefined,background);
      if(window.SamCollector?.target) {collectorReady=data.readiness?.can_collect===true;hasBaseline=data.runs.length>0;}
      window.SamCollector?.update(data);
      supportedSources=ordered(data.supported_sources);retainedSources=data.retained || [];
      canCollect=data.can_collect===true;activeRuns=data.runs.filter(r=>['Queued','Running'].includes(r.status));activeJobs();nightlySchedule(data.nightly_schedule);jobConfigured=!!data.job_configured;
      if (!initialized) {sourceOptions(supportedSources); initialized=true;await preview();}
      controls();sourceCards();
      $('delta-availability').hidden=jobConfigured;
      $('delta-availability').textContent=jobConfigured?'':'Worker launch is not configured on this backend.';
      const select=$('delta-runs');select.replaceChildren(...data.runs.map(r=>{const result=r.status==='Succeeded' ? (r.change_count ? `${count(r.change_count)} changes` : 'No differences') : r.status;const option=node('option',`${r.job_label||r.job_group||'Collection'} · ${new Date(r.created_at).toLocaleString()} · ${result}`);option.value=r.id;return option;}));
      const retainedRun=[previousChangeRun,currentRun?.run].find(r=>r?.id===selected);
      if(retainedRun && !data.runs.some(r=>r.id===selected)){const option=node('option',`${new Date(retainedRun.created_at).toLocaleString()} · Earlier selected run`);option.value=selected;select.append(option);}
      if ((followLatest || !selected) && data.runs.length) selected=data.runs[0].parent_run || data.runs[0].id;select.value=selected;
      await showRun(background);
    } catch(e){window.SamCollector?.error?.(e);if(window.SamCollector?.target){collectorReady=false;controls();$('delta-retry').disabled=true;}error(e);} finally {busy=false;clearTimeout(timer);timer=setTimeout(()=>refresh(true),3000);}
  }
  $('delta-start').addEventListener('click',async()=>{
    if($('delta-start').disabled)return;
    starting=true;controls();
    try {const sources=[...$('delta-sources').querySelectorAll('input:checked')].map(i=>i.value);const result=await api('',{sources});selected=result.run_id;followLatest=true;after=0;const enhancements=sources.filter(id=>authoritySources.includes(id));feedback(`Collection started.${enhancements.length?` ${enhancements.map(id=>sourceLabels[id]).join(' and ')} will run as separate jobs after successful collection.`:''}`);}
    catch(e){error(e);}finally{starting=false;controls();}
    await refresh();
  });
  $('delta-clear').addEventListener('click',()=>selectScenario(null).catch(error));
  $('delta-scenario-toggle').addEventListener('click',()=>{
    if($('delta-scenario-toggle').disabled)return;
    const opening=$('delta-scenarios').hidden;$('delta-scenarios').hidden=!opening;$('delta-scenario-toggle').setAttribute('aria-expanded',String(opening));
    if(opening)$('delta-scenarios').querySelector('button:not(:disabled)')?.focus();
  });
  document.addEventListener('keydown',event=>{if(event.key==='Escape'&&!$('delta-scenarios').hidden){closeScenarios();$('delta-scenario-toggle').focus();}});
  document.addEventListener('click',event=>{if(!$('delta-scenario-picker').contains(event.target))closeScenarios();});
  $('delta-retry').addEventListener('click',async()=>{try{await api(`/${selected}/retry`,{});feedback('Resume requested.');}catch(e){error(e);}await refresh();});
  $('delta-runs').addEventListener('change',()=>{followLatest=false;selected=$('delta-runs').value;after=0;showRun().catch(error);});
  $('delta-previous-changes').addEventListener('click',()=>{if(!previousChangeRun)return;followLatest=false;selected=previousChangeRun.id;after=0;$('delta-source-filter').value='';$('delta-kind-filter').value='';$('delta-search').value='';document.dispatchEvent(new CustomEvent('service:tab',{detail:'changes'}));refresh();});
  for (const id of ['delta-source-filter','delta-kind-filter']) $(id).addEventListener('change',()=>{after=0;showChanges().catch(error);});
  $('delta-filter').addEventListener('submit',e=>{e.preventDefault();after=0;showChanges().catch(error);});
  $('delta-next').addEventListener('click',()=>{after=next;showChanges().catch(error);});
  $('delta-first').addEventListener('click',()=>{after=0;showChanges().catch(error);});
  document.addEventListener('visibilitychange',()=>{if(!document.hidden)refresh();});
  refresh();
})();
