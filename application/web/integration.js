"use strict";
(() => {
  const $ = selector => document.querySelector(selector);
  const state = { data: null, tenants: [], collection: null, usagePage: 0, usersPage: 0, appsPage: 0, request: 0, tab: 'status', reports: {}, detail: null };
  const labels = {Review:'Needs review',Migrate:'Migrate',NotMigrating:'Not migrating',NotStarted:'Not started',InProgress:'In progress',Completed:'Completed'};
  const tabs = ['status','users','m365','apps'];
  const decision = (kind,id) => (state.data?.decisions || []).find(d=>d.entity_type===kind && d.object_id===id) || {disposition:'Review',progress:'NotStarted',version:0,reason:''};
  const text = value => value === null || value === undefined || value === '' ? 'Unknown' : String(value);
  const node = (tag, cls, content) => {
    const element = document.createElement(tag);
    if (cls) element.className = cls;
    if (content !== undefined) element.textContent = content;
    return element;
  };
  async function api(path, body) {
    const response = await fetch(path, {
      method: body === undefined ? 'GET' : 'POST',
      headers: { 'Content-Type': 'application/json', 'x-requested-with': 'software-asset-manager' },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const value = await response.json();
    if (!response.ok) throw Error(value.error || 'Request failed');
    return value;
  }
  function metric(label, value, note) {
    const card = node('article', 'metric');
    card.append(node('div', 'metric-label', label), node('div', 'metric-value', value === null ? '—' : Number(value).toLocaleString()), node('div', 'metric-note', note));
    return card;
  }
  function formatTime(value) {
    return value ? new Date(value).toLocaleString() : 'Not yet validated';
  }
  function statusPanel(open) {
    $('#tenant-status-panel').hidden=!open;$('#tenant-status').setAttribute('aria-expanded',String(open));
    (open?$('#tenant-status-panel'):$('#tenant-status')).focus();
  }
  function statusIndicator(error) {
    const runs=state.collection?.runs||[],active=runs.find(run=>['Queued','Running'].includes(run.status));
    const failed=error||(!active&&(runs[0]?.status==='Failed'||state.collection?.readiness?.connectivity?.status==='Failed'));
    const mode=failed?'error':active?'running':'idle',label=failed?'Error':active?'Running':'Idle';
    const button=$('#tenant-status');button.className=`collector-status is-${mode}`;
    button.title=`${$('#tenant-select').value} · ${label} · View tenant status`;
    button.setAttribute('aria-label',button.title);
    const host=$('#tenant-run-history');host.replaceChildren(node('p','muted','Recent collection runs (up to 30)'));
    if(!runs.length)host.append(node('p','','No collection runs recorded.'));
    for(const run of runs.slice(0,30)){
      const card=node('div','collector-run');
      card.append(node('strong','',`${text(run.status)} · ${(run.sources||[]).join(', ')}`),node('p','',`${formatTime(run.started_at||run.created_at)} · ${text(run.stage)}`));
      if(run.created_at){const duration=Math.max(0,Math.floor(((run.completed_at?new Date(run.completed_at):new Date())-new Date(run.created_at))/1000));card.append(node('p','',`Run time ${Math.floor(duration/60)}m ${duration%60}s`));}
      if(run.completed_at)card.append(node('p','',`Finished ${formatTime(run.completed_at)}`));
      if(run.message||run.error)card.append(node('p','',text(run.message||run.error)));
      host.append(card);
    }
    const link=node('a','text-button','View collection history');link.href=`/service?${new URLSearchParams({tenant:$('#tenant-select').value})}#collection`;host.append(link);
  }
  function renderCollection(data) {
    const status = state.collection || {};
    const readiness = status.readiness || {};
    const retained = (status.retained || []).find(row => row.id === 'm365');
    const run = (status.runs || []).find(row => (row.sources || []).includes('m365'));
    const guidance = $('#m365-guidance');
    const collect = $('#collect');
    collect.href = `/service?tenant=${encodeURIComponent(data.tenant.code)}&source=m365`;
    $('#collection-history').href = `/service?tenant=${encodeURIComponent(data.tenant.code)}#changes`;
    if (data.tenant.is_root) {
      guidance.textContent = "Datasite uses the existing platform collector. Open Collection Service to inspect or refresh its evidence.";
    } else if (readiness.can_collect) {
      guidance.textContent = 'Collector readiness is valid. Open M365 collection to review its shaping and start a run in Collection Service.';
    } else {
      guidance.textContent = `Collection requires validation in Collection Service. Last validation: ${formatTime(readiness.tested_at)}. Connectivity, shaping and run controls are together there.`;
    }
    const host = $('#m365-status');
    host.replaceChildren();
    const readinessCard = node('div', `integration-capability ${readiness.can_collect ? 'available' : 'unavailable'}`);
    readinessCard.append(node('strong', '', readiness.can_collect ? 'Collector readiness · Ready' : 'Collector readiness · Validation required'), node('span', '', readiness.connectivity?.message || 'Run the readiness validation to test workload identity, Graph reports, storage and database access.'));
    if (!data.tenant.is_root) host.append(readinessCard);
    const collectionCard = node('div', `integration-capability ${retained?.status === 'Complete' ? 'available' : 'unavailable'}`);
    const runText = run ? `${run.status} · ${text(run.stage)}` : 'No M365 collection has been requested.';
    const counts = data.m365?.evidence ? `${data.m365.users.length.toLocaleString()} user metrics · ${data.m365.subscriptions.length.toLocaleString()} subscriptions` : 'No accepted M365 evidence';
    collectionCard.append(node('strong', '', `M365 data collection · ${retained?.status || 'Not collected'}`), node('span', '', `${counts} · Latest run: ${runText}`), retained?.last_error ? node('small', '', retained.last_error) : document.createTextNode(''));
    host.append(collectionCard);
  }
  function table(host, headings, rows) {
    host.replaceChildren();
    if (!rows.length) { host.append(node('p', 'integration-empty', 'No accepted records match this view.')); return; }
    const grid = node('table', ''); const head = node('thead', ''); const title = node('tr', '');
    for (const heading of headings) title.append(node('th', '', heading));
    head.append(title); const body = node('tbody', '');
    for (const cells of rows) { const row = node('tr', ''); for (const value of cells) { const cell = node('td', ''); if (value && typeof value === 'object' && value.tagName) cell.append(value); else cell.textContent = text(value); row.append(cell); } body.append(row); }
    grid.append(head, body); host.append(grid);
  }
  function paged(key, host, headings, rows) {
    const tableKey=`integration:${state.data.tenant.code}:${key}:${key==='usage'?$('#usage-report').value:''}`;
    const rerender=()=>{state[key+'Page']=0;if(key==='apps'&&window.SamTable?.publisherFilter(tableKey)&&$('#hide-microsoft').checked){$('#hide-microsoft').checked=false;refresh();return;}({usage:renderUsage,users:renderUsers,apps:renderApps})[key]();};
    rows=window.SamTable?.configure(tableKey,headings.map((heading,index)=>heading==='Publisher'?{key:heading,label:heading,type:'text',get:row=>row[index],firstParty:row=>row.microsoftFirstParty}:heading),rows,rerender)||rows;
    state.reports[key==='usage'?'m365':key] = {headings,rows:rows.map(cells=>cells.map(value=>value?.tagName ? value.textContent : text(value)))};
    const prop = key+'Page'; state[prop] = Math.max(0,Math.min(state[prop],Math.max(0,Math.ceil(rows.length/25)-1)));
    table(host,headings,rows.slice(state[prop]*25,(state[prop]+1)*25));
    if(window.SamTable){const grid=host.querySelector('table');if(grid)window.SamTable.attach(grid,tableKey);else {if(host.previousElementSibling?.classList.contains('table-tools'))host.previousElementSibling.remove();host.before(window.SamTable.toolbar(tableKey));}}
    $(`#${key}-page`).textContent=`${rows.length.toLocaleString()} records · Page ${state[prop]+1} of ${Math.max(1,Math.ceil(rows.length/25))}`;
    $(`#${key}-prev`).disabled=state[prop]===0; $(`#${key}-next`).disabled=(state[prop]+1)*25>=rows.length;
  }
  function selectTab(tab,focus=false) {
    state.tab=tabs.includes(tab)?tab:'status';
    for(const key of tabs){const button=$(`#tab-${key}`),selected=key===state.tab;button.setAttribute('aria-selected',String(selected));button.tabIndex=selected?0:-1;$(`#panel-${key}`).hidden=!selected;if(selected&&focus)button.focus();}
    history.replaceState(null,'',`${location.pathname}${location.search}#${state.tab}`);
  }
  function detailButton(kind,id,label) {const button=node('button','text-button migration-record',text(label));button.type='button';button.onclick=()=>openDetail(kind,id);return button;}
  function renderOverview() {
    const root=state.data.tenant.is_root;
    $('#overview-title').textContent=root?'Datasite landscape':'Migration progress';
    $('#overview-description').textContent=root?'Accepted directory and M365 evidence in the existing Datasite workspace.':'Progress reflects saved decisions. This workspace does not execute migrations.';
    if(root){
      const headings=['Scope','Total'],rows=[['Users',state.data.users.length],['Applications',state.data.apps.length],['M365 user metrics',state.data.m365?.users?.length||0],['Subscriptions',state.data.m365?.subscriptions?.length||0]];
      table($('#migration-progress'),headings,rows);state.reports.status={headings,rows};return;
    }
    const rows=[];
    for(const [kind,items] of [['user',state.data.users.map(row=>row.source)],['app',state.data.apps]]) {
      const saved=items.map(row=>decision(kind,row.Id||row.ServicePrincipalId));
      rows.push([kind==='user'?'Users':'Applications',items.length,saved.filter(d=>d.disposition==='Review').length,saved.filter(d=>d.disposition==='Migrate').length,saved.filter(d=>d.disposition==='NotMigrating').length,saved.filter(d=>d.progress==='InProgress').length,saved.filter(d=>d.progress==='Completed').length]);
    }
    const headings=['Scope','Total','Needs review','Migrate','Not migrating','In progress','Completed'];
    table($('#migration-progress'),headings,rows);state.reports.status={headings,rows};
  }
  function renderUsage() {
    const data = state.data; if (!data) return;
    const report = $('#usage-report').value, licensing = report === 'Licensing', q = $('#usage-filter').value.trim().toLowerCase();
    const users = data.m365?.users || [], subscriptions = data.m365?.subscriptions || [];
    const rows = (licensing ? subscriptions : users.filter(user => user[report] && typeof user[report] === 'object')).filter(row => JSON.stringify(row).toLowerCase().includes(q));
    const fields = licensing ? ['skuPartNumber', 'skuId', 'consumedUnits', 'enabled', 'capabilityStatus'] : [...new Set((state.data.m365?.users || []).filter(user => user[report]).flatMap(user => Object.keys(user[report])))].filter(key => !['User Principal Name', 'Owner Principal Name', 'Display Name'].includes(key));
    const values = rows.map(row => licensing ? [row.skuPartNumber, row.skuId, row.consumedUnits, row.prepaidUnits?.enabled, row.capabilityStatus] : [row.DirectoryUserId && data.users.some(u=>u.source.Id===row.DirectoryUserId) ? detailButton('user',row.DirectoryUserId,row.DisplayName||row.UserPrincipalName) : row.DisplayName || row[report]['Display Name'], row.UserPrincipalName, row.DirectoryPresent ? 'Linked' : 'Report only', ...fields.map(field => row[report][field])]);
    paged('usage',$('#usage-results'), licensing ? ['Subscription', 'SKU ID', 'Assigned seats', 'Enabled seats', 'Status'] : ['Name', 'User', 'Directory relationship', ...fields], values);
    const capability = (data.capabilities || []).find(row => row.id === (licensing ? 'licensing' : report.toLowerCase()));
    const matched=state.reports.m365.rows.length;
    $('#usage-provenance').textContent = `${report} · ${capability?.status || 'Not collected'} · ${matched.toLocaleString()} matching records · ${data.m365?.evidence?.report_period || 'Unknown period'} · Collected ${data.m365?.evidence?.collected_at ? formatTime(data.m365.evidence.collected_at) : 'Not collected'}. Report refresh dates and activity dates are supplied by the source.`;
  }
  function renderApps() {
    const data = state.data; if (!data) return;
    const q = $('#app-filter').value.trim().toLowerCase();
    const rows = data.apps.filter(app => `${app.DisplayName || ''} ${app.PublisherName || ''}`.toLowerCase().includes(q) && (data.tenant.is_root||$('#app-disposition').value==='all'||decision('app',app.Id||app.ServicePrincipalId).disposition===$('#app-disposition').value));
    const values = rows.map(app => {
      const link = detailButton('app',app.Id||app.ServicePrincipalId,app.DisplayName),saved=decision('app',app.Id||app.ServicePrincipalId);
      const activity = app.activity || {};
      const values=[link, app.PublisherName, ...(data.tenant.is_root?[]:[labels[saved.disposition], labels[saved.progress]]), activity.sign_ins, activity.successful_sign_ins, activity.active_users, activity.last_sign_in ? formatTime(activity.last_sign_in) : activity.status === 'Accepted' && activity.sign_ins === 0 ? 'No sign-ins in window' : 'Unknown'];values.microsoftFirstParty=window.SamTable?.microsoftFirstParty(app)===true;return values;
    });
    paged('apps',$('#apps'), ['Application', 'Publisher', ...(data.tenant.is_root?[]:['Disposition', 'Progress']), 'Logins', 'Successful logins', 'Active users', 'Last login'], values);
    const evidence = data.access_evidence;
    $('#app-provenance').textContent = evidence ? `Accepted interactive sign-ins · ${evidence.window_start ? formatTime(evidence.window_start) : 'Unknown start'} through ${evidence.window_end ? formatTime(evidence.window_end) : 'Unknown end'} · Collected ${formatTime(evidence.collected_at)}. Missing evidence is Unknown; zero means a collected count of zero.` : 'Login evidence has not been collected for this tenant.';
    $('#app-collection').href = `/service?tenant=${encodeURIComponent(data.tenant.code)}&source=access`;
  }
  function renderUsers() {
    const query=$('#user-filter').value.toLowerCase(),filter=$('#user-match').value;
    const rows=(state.data?.users||[]).filter(row=>{
      const excluded=decision('user',row.source.Id).disposition==='NotMigrating',matched=row.relationship.status==='Connected';
      return JSON.stringify(row).toLowerCase().includes(query) && (state.data.tenant.is_root||filter==='all'||filter==='excluded'&&excluded||filter==='matched'&&!excluded&&matched||filter==='unmatched'&&!excluded&&!matched);
    });
    const values=rows.map(row=>{if(state.data.tenant.is_root)return [detailButton('user',row.source.Id,row.source.DisplayName),row.source.UserPrincipalName,row.source.Department,Array.isArray(row.source.ProxyAddresses)?row.source.ProxyAddresses.join('; '):null];const d=decision('user',row.source.Id);return [detailButton('user',row.source.Id,row.source.DisplayName),row.source.UserPrincipalName,d.disposition==='NotMigrating'?'Not migrating':row.relationship.status==='Connected'?'Matched':'Not matched',row.relationship.destination?.DisplayName||'Unassigned',labels[d.disposition],labels[d.progress]];});
    paged('users',$('#users'),state.data.tenant.is_root?['User','UPN','Department','Proxy addresses']:['User','UPN','Match','Datasite user','Disposition','Progress'],values);
    $('#user-count').textContent=`${rows.length} matching users`;
  }
  function renderMapping(row) {
    const host=$('#detail-mapping');host.replaceChildren();
      const source = row.source, relationship = row.relationship, destination = relationship.destination;
      const card = node('article', 'integration-user');
      const status = node('span', `integration-status ${String(relationship.status).toLowerCase()}`, `${text(relationship.status)} · ${text(relationship.method || 'No confident match')}`);
      const target = node('div', 'integration-target');
      target.append(node('strong', '', destination ? text(destination.DisplayName) : 'No Datasite relationship'), node('small', '', destination ? text(destination.UserPrincipalName) : 'Search to map this user'));
      const input = document.createElement('input');
      input.type = 'search'; input.placeholder = 'Search Datasite user to override'; input.setAttribute('aria-label', `Map ${text(source.DisplayName)} to a Datasite user`);
      const results = node('div', 'integration-results'); let selected = null;
      input.oninput = () => {
        selected = null; results.replaceChildren(); const q = input.value.trim().toLowerCase(); if (q.length < 2) return;
        const candidates = (state.data.destinations || []).filter(user => `${user.DisplayName || ''} ${user.UserPrincipalName || ''} ${user.Mail || ''}`.toLowerCase().includes(q)).slice(0, 8);
        for (const user of candidates) {
          const button = node('button', 'text-button', `${text(user.DisplayName)} · ${text(user.UserPrincipalName)}`); button.type = 'button';
          button.onclick = () => { selected = user; input.value = `${text(user.DisplayName)} · ${text(user.UserPrincipalName)}`; results.replaceChildren(); };
          results.append(button);
        }
      };
      const save = node('button', 'button button-quiet', 'Save mapping'); save.type = 'button';
      save.onclick = async () => {
        if (!selected) { $('#detail-message').textContent = 'Choose a Datasite user from the search results first.'; return; }
        save.disabled = true;
        try { const saved = await api('/api/integration/mappings', { tenant: state.detail.tenant, source_user_id: source.Id, destination_user_id: selected.Id, version: row.mapping_version ?? 0 }); row.mapping_version = saved.version; target.replaceChildren(node('strong','',selected.DisplayName),node('small','',selected.UserPrincipalName));status.textContent='Connected · Manual';await refresh();$('#detail-message').textContent='User mapping saved.'; }
        catch (error) { $('#detail-message').textContent = error.message; }
        finally { save.disabled = false; }
      };
      input.hidden=save.hidden=!state.data.can_manage;card.append(node('h3','','Datasite identity'), status, target, input, results, save); host.append(card);
  }
  function renderUserM365(source) {
    const host=$('#detail-m365'),data=state.data;host.replaceChildren();host.hidden=false;
    const normalize=value=>String(value||'').trim().toLowerCase();
    const users=data.m365?.users||[],byId=users.filter(u=>normalize(u.DirectoryUserId)===normalize(source.Id));
    const matches=byId.length?byId:users.filter(u=>!u.DirectoryUserId&&normalize(u.UserPrincipalName)===normalize(source.UserPrincipalName));
    const user=matches.length===1?matches[0]:null,evidence=data.m365?.evidence;
    host.append(node('h3','','M365 summary'),node('p','small-label',`${data.tenant.code} · ${evidence?.report_period||'Period unknown'} · Collected ${evidence?.collected_at?formatTime(evidence.collected_at):'Not collected'}`));
    if(!user)host.append(node('p','small-label',matches.length>1?'Multiple report identities match this user; summary cannot be attributed safely.':'No M365 report row is linked to this user in the selected tenant.'));
    const cards=node('div','user-m365-grid');
    const fields={Exchange:[['Items','Item Count'],['Storage used (bytes)','Storage Used (Byte)'],['Last activity','Last Activity Date']],OneDrive:[['Files','File Count'],['Active files','Active File Count'],['Storage used (bytes)','Storage Used (Byte)'],['Last activity','Last Activity Date']],Teams:[['Team chats','Team Chat Message Count'],['Private chats','Private Chat Message Count'],['Meetings','Meeting Count'],['Calls','Call Count'],['Last activity','Last Activity Date']]};
    for(const report of ['Exchange','OneDrive','Teams','Licensing']){
      const capability=(data.capabilities||[]).find(c=>c.id===(report==='Licensing'?'licensing':report.toLowerCase())),record=user?.[report],card=node('article','user-m365-card');
      card.append(node('h4','',report));
      const available=report==='Licensing'?user?.DirectoryPresent===true&&Array.isArray(user?.Licenses):!!record;
      card.append(node('p','small-label',available?'Collected evidence':capability?.status==='Available'?'No user row in this report':capability?.status||'Not collected'));
      const dl=node('dl');
      if(report==='Licensing'){
        if(user?.DirectoryPresent===true&&Array.isArray(user?.Licenses)){
          dl.append(node('dt','','Assigned licenses'),node('dd','',String(user.Licenses.length)));
          card.append(dl,node('p','',user.Licenses.map(l=>l.SkuPartNumber||l.SkuId).join(', ')||'No assigned licenses reported'));
        } else card.append(node('p','small-label','License assignments unknown'));
      } else {
        for(const [label,key] of fields[report])dl.append(node('dt','',label),node('dd','',text(record?.[key])));
        dl.append(node('dt','','Report refreshed'),node('dd','',text(record?.['Report Refresh Date'])));card.append(dl);
      }
      const link=node('a','text-button','View source evidence');
      link.href=`/service/sources?${new URLSearchParams({workspace:data.tenant.code,source:'m365',collection:'UserMetrics',field:'UserPrincipalName',value:user?.UserPrincipalName||source.UserPrincipalName||'',q:user?.UserPrincipalName||source.Id})}`;card.append(link);
      cards.append(card);
    }
    host.append(cards);
  }
  function openDetail(kind,id) {
    const data=state.data,row=kind==='user'?data.users.find(row=>row.source.Id===id):data.apps.find(row=>(row.Id||row.ServicePrincipalId)===id);
    if(!row)return;
    const source=kind==='user'?row.source:row,saved=decision(kind,id);
    state.detail={kind,id,tenant:data.tenant.code,version:saved.version};
    $('#detail-m365').replaceChildren();$('#detail-m365').hidden=kind!=='user';if(kind==='user')renderUserM365(source);
    $('#detail-title').textContent=text(source.DisplayName);$('#detail-kind').textContent=`${data.tenant.code} · ${kind==='user'?'User':'Application'} ${data.tenant.is_root?'summary':'disposition'}`;
    const pairs=kind==='user'?[['User principal name',source.UserPrincipalName],['Proxy addresses',Array.isArray(source.ProxyAddresses)?source.ProxyAddresses.join('; ')||'None reported':null],['Directory ID',id],['Identity match',row.relationship.status]]:[['Publisher',source.PublisherName],['Application ID',source.AppId],['Logins',source.activity?.sign_ins],['Successful logins',source.activity?.successful_sign_ins],['Active users',source.activity?.active_users],['Last login',source.activity?.last_sign_in]];
    table($('#detail-evidence'),['Evidence','Value'],pairs);
    const link=node('a','button button-quiet',kind==='user'?'View directory report':'View Entra application');
    link.href=kind==='user'?`/objects?${new URLSearchParams({workspace:data.tenant.code,tenant:data.tenant.directory_id,type:'user',id})}`:`/it?${new URLSearchParams({workspace:data.tenant.code,tenant:data.tenant.directory_id,service_principal:id})}`;
    $('#detail-evidence').append(link);$('#detail-mapping').replaceChildren();if(kind==='user'&&!data.tenant.is_root)renderMapping(row);$('#disposition-form').hidden=!!data.tenant.is_root;for(const field of $('#disposition-form').querySelectorAll('input,select,textarea,button'))field.disabled=!data.can_manage;
    $('#detail-disposition').value=saved.disposition;$('#detail-progress').value=saved.progress;$('#detail-reason').value=saved.reason;
    $('#detail-saved').textContent=saved.actor?`Last saved by ${saved.actor} · ${formatTime(saved.updated_at)} · Version ${saved.version}`:'No saved migration decision';
    $('#detail-message').textContent='';lockProgress();$('#migration-detail').showModal();
  }
  function lockProgress(){const excluded=$('#detail-disposition').value!=='Migrate';$('#detail-progress').disabled=!state.data?.can_manage||excluded;if(excluded)$('#detail-progress').value='NotStarted';}
  async function saveDisposition(event) {
    event.preventDefault();const detail=state.detail;if(!detail||state.data?.tenant.is_root||!state.data?.can_manage)return;
    $('#detail-save').disabled=true;
    try{await api('/api/integration/dispositions',{tenant:detail.tenant,entity_type:detail.kind,object_id:detail.id,version:detail.version,disposition:$('#detail-disposition').value,progress:$('#detail-progress').value,reason:$('#detail-reason').value});$('#migration-detail').close();await refresh();$('#message').textContent='Migration disposition saved.';}
    catch(error){$('#detail-message').textContent=error.message;}
    finally{$('#detail-save').disabled=false;}
  }
  function reportContext(){return `${state.data.tenant.code} · ${state.tab==='m365'?$('#usage-report').value:state.tab} · Filtered view · ${new Date().toLocaleString()}`;}
  function exportCsv() {
    const report=state.reports[state.tab];if(!state.data||!report)return;
    const cell=value=>{let s=text(value);if(/^[\s]*[=+\-@\t\r]/.test(s))s="'"+s;return '"'+s.replaceAll('"','""')+'"';};
    const contents='\uFEFF'+[[reportContext()],[state.tab==='apps'?$('#app-provenance').textContent:state.tab==='m365'?$('#usage-provenance').textContent:'Saved migration decisions'],report.headings,...report.rows].map(row=>row.map(cell).join(',')).join('\r\n');
    const url=URL.createObjectURL(new Blob([contents],{type:'text/csv;charset=utf-8'})),link=node('a');link.href=url;link.download=window.SamTable.reportFilename(state.data.tenant.code,`tenant-manager-${state.tab}`,'csv');link.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
  }
  function printReport(){const report=state.reports[state.tab];if(!state.data||!report)return;const host=$('#migration-print');host.replaceChildren(node('h1','','Tenant manager report'),node('p','',reportContext()),node('p','',state.tab==='apps'?$('#app-provenance').textContent:state.tab==='m365'?$('#usage-provenance').textContent:'Progress reflects saved decisions; it does not verify execution of a migration.'));const body=node('div');table(body,report.headings,report.rows);host.append(body);window.print();}
  function render(data) {
    state.data = data;
    $('#summary').replaceChildren(
      metric('Directory users', data.summary.directory_users, 'Accepted directory records'),
      metric('Active users', data.summary.active_users, 'Any activity in the retained M365 reporting period'),
      metric('Active apps', data.summary.active_apps, 'Enabled enterprise applications'),
      data.tenant.is_root?metric('Subscriptions',data.m365?.subscriptions?.length||0,'Collected M365 license inventory'):metric('Mapped users', data.summary.mapped_users, 'Connected to Datasite'),
    );
    $('#user-match').disabled=!!data.tenant.is_root;$('#app-disposition').disabled=!!data.tenant.is_root;
    renderCollection(data);
    const capabilities = $('#capabilities'); capabilities.replaceChildren();
    for (const capability of data.capabilities || []) {
      const item = node('div', `integration-capability ${String(capability.status).toLowerCase()}`);
      item.append(node('strong', '', `${text(capability.id)} · ${text(capability.status)}`), node('span', '', text(capability.endpoint)), capability.message ? node('small', '', text(capability.message)) : document.createTextNode(''));
      capabilities.append(item);
    }
    renderOverview();renderUsage(); renderApps();
    renderUsers();
  }
  async function refresh() {
    const request = ++state.request;
    $('#export-report').disabled=$('#print-report').disabled=true;$('#refresh').disabled=true;$('#refresh').setAttribute('aria-busy','true');
    try {
      $('#message').textContent = 'Refreshing integration evidence…';
      const code = $('#tenant-select').value;
      if (!code) { $('#message').textContent = 'Create or select a ready tenant first.'; return; }
      if (state.data && state.data.tenant.code !== code) {
        state.data = null; state.collection = null; state.usagePage = state.usersPage = state.appsPage = 0;state.reports={};
        for (const id of ['summary','users','apps','usage-results','capabilities','m365-status','migration-progress']) $(`#${id}`).replaceChildren();
        for (const id of ['usage-provenance','app-provenance','m365-guidance','usage-page']) $(`#${id}`).textContent = '';
      }
      const [data, collection] = await Promise.all([
        api(`/api/integration?${new URLSearchParams({ tenant: code, include_microsoft: !$('#hide-microsoft').checked })}`),
        state.canViewCollection?api(code==='DSUS'?'/service/api/delta':`/service/api/tenants/${encodeURIComponent(code)}/delta`):Promise.resolve({runs:[]}),
      ]);
      if (request !== state.request) return;
      state.collection = collection; render(data);statusIndicator(); $('#message').textContent = `${data.tenant.code} evidence and collection status refreshed at ${formatTime(new Date())}.`;
    } catch (error) { if (request === state.request) { $('#message').textContent = error.message;statusIndicator(error);state.reports={}; } }
    finally { if(request===state.request){$('#refresh').disabled=false;$('#refresh').setAttribute('aria-busy','false');$('#export-report').disabled=$('#print-report').disabled=!state.reports[state.tab];} }
  }
  async function init() {
    try {
      const session=await api('/api/session');state.canViewCollection=session.permissions.includes('collection.read');
      const all = await api('/api/tenants'); state.tenants = [all.root||{code:'DSUS',name:'Datasite'},...all.tenants.filter(tenant => tenant.status === 'Ready'&&tenant.code!=='DSUS')];
      const select = $('#tenant-select'), requested = new URLSearchParams(location.search).get('tenant');
      for (const tenant of state.tenants) select.add(new Option(`${tenant.name} · ${tenant.code}`, tenant.code, tenant.code === requested, tenant.code === requested));
      select.value=state.tenants.some(t=>t.code===requested)?requested:'DSUS';
      $('#tenant-status').onclick=()=>statusPanel($('#tenant-status-panel').hidden);
      $('#tenant-status-close').onclick=()=>statusPanel(false);
      $('#tenant-status-panel').onkeydown=event=>{if(event.key==='Escape'){event.preventDefault();statusPanel(false);}};
      document.addEventListener('click',event=>{if(!$('#tenant-status-panel').hidden&&!$('#tenant-status-panel').contains(event.target)&&!$('#tenant-status').contains(event.target))statusPanel(false);});
      select.onchange = () => {const query=new URLSearchParams(location.search);query.set('tenant',select.value);history.replaceState(null,'',`${location.pathname}?${query}#${state.tab}`);return refresh();}; $('#hide-microsoft').onchange = () => { if($('#hide-microsoft').checked&&state.data)window.SamTable?.clearPublisherFilter(`integration:${state.data.tenant.code}:apps:`);state.appsPage = 0; return refresh(); }; $('#refresh').onclick = refresh; $('#user-filter').oninput = $('#user-match').onchange = () => {state.usersPage=0;renderUsers();};
      $('#usage-report').onchange = $('#usage-filter').oninput = () => {state.usagePage = 0; renderUsage();};
      $('#usage-prev').onclick = () => {state.usagePage--; renderUsage();}; $('#usage-next').onclick = () => {state.usagePage++; renderUsage();};
      $('#app-filter').oninput = $('#app-disposition').onchange = () => {state.appsPage=0;renderApps();};
      for(const key of ['users','apps']){const render=key==='users'?renderUsers:renderApps;$(`#${key}-prev`).onclick=()=>{state[key+'Page']--;render();};$(`#${key}-next`).onclick=()=>{state[key+'Page']++;render();};}
      for(const [index,key] of tabs.entries()){const button=$(`#tab-${key}`);button.onclick=()=>selectTab(key);button.onkeydown=event=>{let next;if(event.key==='ArrowRight')next=(index+1)%tabs.length;else if(event.key==='ArrowLeft')next=(index+tabs.length-1)%tabs.length;else if(event.key==='Home')next=0;else if(event.key==='End')next=tabs.length-1;else return;event.preventDefault();selectTab(tabs[next],true);};}
      selectTab(location.hash.slice(1));
      for(const button of document.querySelectorAll('[data-platform]'))button.onclick=()=>{for(const item of document.querySelectorAll('[data-platform]'))item.setAttribute('aria-pressed',String(item===button));$('#usage-report').value=button.dataset.platform;state.usagePage=0;renderUsage();};
      $('#detail-close').onclick=()=>$('#migration-detail').close();$('#detail-disposition').onchange=lockProgress;$('#disposition-form').onsubmit=saveDisposition;
      window.SamTable?.reportAction?.($('#export-report'),'csv');window.SamTable?.reportAction?.($('#print-report'),'pdf');
      $('#export-report').onclick=exportCsv;$('#print-report').onclick=printReport;$('#print-report').title='Report to PDF';
      const platform={exchange:'Exchange',onedrive:'OneDrive',teams:'Teams',licensing:'Licensing'}[new URLSearchParams(location.search).get('platform')];
      if(platform){$('#usage-report').value=platform;for(const button of document.querySelectorAll('[data-platform]'))button.setAttribute('aria-pressed',String(button.dataset.platform===platform));}
      await refresh();
      window.setInterval(() => { if (!document.hidden && !$('#migration-detail').open && !document.querySelector('input:focus,select:focus,textarea:focus')) refresh(); }, 10000);
    } catch (error) { $('#message').textContent = error.message;statusIndicator(error); }
  }
  init();
})();
