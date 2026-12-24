"use strict";
(() => {
  const $=s=>document.querySelector(s),workspace=window.samTenant||'DSUS';
  const el=(tag,text,cls)=>{const n=document.createElement(tag);if(text!=null)n.textContent=text;if(cls)n.className=cls;return n;};
  const themeColors={accent:'--dashboard-accent',background:'--dashboard-background',surface:'--surface',surface_soft:'--surface-soft',text:'--text',muted:'--muted',border:'--border',link:'--blue',heading:'--dashboard-heading',value:'--dashboard-value'};
  const datasiteColors={accent:'#ff7514',background:'#f1f0eb',surface:'#ffffff',surface_soft:'#f7f7f7',text:'#1f1d1a',muted:'#5c5c5c',border:'#d9d9d9',link:'#53636d',heading:'#1f1d1a',value:'#1f1d1a'};
  function validateTheme(t){
    if(t==null)return;
    const keys=(o,allowed)=>{if(!o||typeof o!=='object'||Array.isArray(o)||Object.keys(o).some(k=>!allowed.includes(k)))throw Error('Unsupported dashboard theme field.');};
    keys(t,['preset','colors','series','font_family','heading_font_family']);
    const color=v=>typeof v==='string'&&/^#[0-9a-f]{6}$/i.test(v);
    const font=v=>typeof v==='string'&&v.length<=64&&v.trim()===v&&/^[A-Za-z][A-Za-z0-9 -]*$/.test(v);
    if(t.preset!=null&&t.preset!=='datasite')throw Error('Supported dashboard theme preset: datasite.');
    if(t.colors!=null){keys(t.colors,Object.keys(themeColors));if(Object.values(t.colors).some(v=>!color(v)))throw Error('Theme colors must use #RRGGBB.');}
    if(t.series!=null&&(!Array.isArray(t.series)||t.series.length!==4||t.series.some(v=>!color(v))))throw Error('Provide four #RRGGBB chart series colors.');
    for(const key of ['font_family','heading_font_family'])if(t[key]!=null&&!font(t[key]))throw Error('Use a plain font family name up to 64 characters; font files must already be available.');
  }
  function applyTheme(t){
    validateTheme(t);
    const host=$('#main'),seriesVars=[1,2,3,4].map(n=>'--dashboard-series-'+n);
    for(const name of [...Object.values(themeColors),...seriesVars,'--dashboard-font','--dashboard-heading-font'])host.style.removeProperty(name);
    host.removeAttribute('data-dashboard-brand');
    if(t==null)return;
    host.setAttribute('data-dashboard-brand',t.preset||'custom');
    const branded=t.preset==='datasite',colors={...(branded?datasiteColors:{}),...(t.colors||{})};
    for(const [key,value] of Object.entries(colors))host.style.setProperty(themeColors[key],value);
    const series=t.series||(branded?['#ff7514','#53636d','#1f1d1a','#1f4d78']:null);
    series?.forEach((value,i)=>host.style.setProperty(seriesVars[i],value));
    const body=t.font_family||(branded?'TT Datasite':null),heading=t.heading_font_family||body;
    if(body)host.style.setProperty('--dashboard-font',JSON.stringify(body)+', Inter, Arial, sans-serif');
    if(heading)host.style.setProperty('--dashboard-heading-font',JSON.stringify(heading)+', Inter, Arial, sans-serif');
  }
  window.SamDashboardTheme={validate:validateTheme,apply:applyTheme};
  const number=v=>v==null?'Unknown':Number(v).toLocaleString(),date=v=>v?new Date(v).toLocaleString():'Unknown';
  const labels={name:'Application',domain:'UPN domain',active_apps:'Active applications',status:'Accepted status',collected_at:'Collected at (UTC)',successful_logins:'Successful logins',active_users:'Unique active users',failed_attempts:'Failed attempts',date:'UTC day',coverage:'Coverage'};
  const groupColumns={group_name:'Group',origin:'Inventory origin',group_type:'Group type',entra_id:'Entra object ID',ad_id:'On-prem AD identity',sid:'AD SID',cloud_observed_at:'Entra snapshot (UTC)',ad_observed_at:'AD observed (UTC)',owner_status:'Owner evidence',owner_names:'Graph-visible owner names',owner_unreadable:'Owner names unavailable',last_observed_change_at:'Last observed directory change (UTC)',configured_apps:'Configured applications',observed_apps:'Assigned apps with sign-ins (app-wide)',query_occurrences:'Directory query references',last_query_at:'Last query (UTC)',query_evidence:'Directory query evidence'};
  const groupMeasures=['groups','assigned_groups','groups_with_app_activity','groups_with_query_evidence','unmatched_query_occurrences'];
  const groupOrigins=['Entra only','On-prem only','Synced match'];
  let catalog=null,selected=null,definition=null,data=null,controller=null,sequence=0,charts=[],exportProviders=[],exportAction=null,reportAction=null,pdfProviders=[],brandMode='report';
  function applyBrand(){applyTheme(brandMode==='datasite'?{preset:'datasite'}:definition?.theme);}
  for(const mode of ['report','datasite'])$('#dashboard-brand-'+mode).onchange=()=>{brandMode=mode;applyBrand();};
  $('#dashboard-export-pdf').onclick=async()=>{
    if(!reportAction)return;const ticket=sequence,action=reportAction,button=$('#dashboard-export-pdf'),base={title:definition.name,description:definition.description,workspace,generatedAt:new Date().toLocaleString(),theme:window.SamDashboardReport.theme($('#main'))};button.disabled=true;$('#dashboard-export-status').textContent='Preparing report PDF…';
    try{const report=await action();if(ticket!==sequence)throw Error('Dashboard changed. Please export again.');await window.SamDashboardReport.download({...base,...report});if(ticket===sequence)$('#dashboard-export-status').textContent='Report PDF downloaded.';}
    catch(e){if(ticket===sequence)$('#dashboard-export-status').textContent='PDF export failed: '+e.message;}
    finally{if(ticket===sequence)button.disabled=!reportAction;}
  };
  function reportPeriod(){const accepted=data?.from?data:definition.options.hide_microsoft?data?.without_microsoft:data?.all_apps;return data?.period||(definition.options.lookback_days?'D'+definition.options.lookback_days:accepted?.from&&accepted?.to?accepted.from.slice(0,10)+' to '+accepted.to.slice(0,10):'Latest');}
  function genericReport(){return {period:reportPeriod(),sections:pdfProviders.map(f=>f()),scope:$('#dashboard-scope').textContent};}
  $('#dashboard-export-csv').onclick=()=>exportAction?.();
  function exportGeneric(){
    const rows=[['Widget','Record','Metric','Value'],...exportProviders.flatMap(f=>f())];
    const cell=v=>{let text=v==null?'Unavailable':String(v);if(/^\s*[=+@-]/.test(text))text="'"+text;return '"'+text.replaceAll('"','""')+'"';};
    const url=URL.createObjectURL(new Blob([rows.map(r=>r.map(cell).join(',')).join('\r\n')],{type:'text/csv;charset=utf-8'})),a=el('a');a.href=url;a.download=window.SamDashboardReport.filename(definition.name,reportPeriod(),'csv');a.click();setTimeout(()=>URL.revokeObjectURL(url),0);
  }
  function readyExports(action,report=null){exportAction=action;reportAction=report;$('#dashboard-export-csv').disabled=!action;$('#dashboard-export-pdf').disabled=!report;}
  $('#dashboard-workspace').textContent=workspace+' workspace';
  async function api(path,options={}) {
    const c=new AbortController(),timer=setTimeout(()=>c.abort(),45000);const cancel=()=>c.abort();options.signal?.addEventListener('abort',cancel,{once:true});if(options.signal?.aborted)c.abort();
    try{const response=await fetch(path,{credentials:'same-origin',...options,signal:c.signal});let result;try{result=await response.json();}catch{throw Error(`Dashboard service returned an unreadable response (${response.status}). Retry refresh.`);}if(!response.ok)throw Error(result.error||`Dashboard request failed (${response.status}).`);return result;}
    catch(e){if(e.name==='AbortError')throw Error('Dashboard request timed out or was cancelled. Retry refresh.');throw e;}
    finally{clearTimeout(timer);options.signal?.removeEventListener('abort',cancel);}
  }
  function table(hostId, rows, definitions, widget) {
    const host = $(hostId), key = `dashboard:${workspace}:${selected?.id||"preview"}:${selected?.version||0}:${hostId}`, columns = definitions.map(([key, label, type]) => ({key,label,type,get:r=>key==='svr_records'?(r[key]||[]).map(v=>v.key).join(', '):r[key]}));
    let page = 1,exportRows=[];
    if(hostId!=='#dashboard-ai-details')pdfProviders.push(()=>({title:widget.title||hostId.replace('#dashboard-widget-',''),note:'All filtered records ('+exportRows.length+').',headings:columns.map(c=>c.label),rows:exportRows.map(r=>columns.map(c=>c.get(r))),empty:exportRows.length?null:'No matching records.'}));
    if(hostId!=='#dashboard-ai-details')exportProviders.push(()=>exportRows.flatMap((r,i)=>columns.map(c=>[widget.title||hostId.replace('#dashboard-widget-',''),i+1,c.label,c.get(r)])));
    function draw() {
      host.replaceChildren();
      const filtered = window.SamTable.configure(key, columns, rows, () => { page = 1; draw(); });
      exportRows=filtered;
      const table = el('table'); table.dataset.tableManual = '';
      const head = el('thead'), tr = el('tr'), body = el('tbody');
      for (const c of columns) tr.append(el('th', c.label));
      head.append(tr);
      for (const row of filtered.slice((page-1)*widget.page_size, page*widget.page_size)) {
        const tr = el('tr');
        for (const c of columns) {
          const td = el('td'), value = row[c.key];
          if (c.key === 'svr_records') {
            for(const record of value||[]){const link=el('a',record.key);link.href='/insights/explorer?'+new URLSearchParams({source:'svr',collection:'Records',filters:JSON.stringify([{column:'SvrRequestKey',type:'text',op:'eq',value:record.key}]),workspace});link.title=[record.basis,record.business_unit,record.status].filter(Boolean).join(' · ');td.append(link,document.createTextNode(' '));}
            if(!value?.length)td.textContent='No matching SVR record';
          } else if (c.key === 'name' && row.shadow_app_id) {
            const link=el('a',value);link.href='/shadow-ai?'+new URLSearchParams({tab:'apps',app:row.shadow_app_id,workspace});td.append(link);
          } else if (c.key === 'name' && row.service_principal_id && window.SamObjects) {
            td.append(window.SamObjects.link({type:'application',id:row.service_principal_id,tenant:workspace,workspace},value || row.app_id));
          } else if (c.key === 'domain') {
            const link=el('a',value);link.href='/insights/dashboard?'+new URLSearchParams({view:'domains',domain:value,workspace});td.append(link);
          } else if (c.key === 'name' && row.source) {
            const link = el('a', value); link.href = '/insights/explorer?' + new URLSearchParams({source:row.source,workspace:row.workspace||workspace});
            link.dataset.insightsPermission = 'collection.read'; td.append(link);
          } else td.textContent = c.type === 'number' ? number(value) : value == null ? 'Unknown' : String(value);
          tr.append(td);
        }
        body.append(tr);
      }
      table.append(head,body); const wrap = el('div',null,'table-scroll'); wrap.append(table); host.append(wrap);
      window.SamTable.attach(table,key);
      if (!filtered.length) host.append(el('p','No matching records. Adjust or clear the filters.'));
      const footer=el('div',null,'dashboard-pagination'),prev=el('button','Previous','button button-quiet'),next=el('button','Next','button button-quiet');
      prev.type=next.type='button'; prev.disabled=page===1; next.disabled=page*widget.page_size>=filtered.length;
      prev.onclick=()=>{page--;draw();}; next.onclick=()=>{page++;draw();};
      footer.append(prev,el('span',`${number(filtered.length)} records · Page ${page} of ${Math.max(1,Math.ceil(filtered.length/widget.page_size))}`),next); host.append(footer);
    }
    draw();
  }
  function aiPane(panel,w){
    const group=data.groups[w.field];panel.classList.add('dashboard-ai-pane');panel.dataset.category=w.field;
    panel.append(el('p',number(group.apps),'dashboard-value'),el('p',`${number(group.users)} unique ${group.users===1?'user':'users'}`,'ai-users'));
    panel.append(el('p',w.field==='verified'?'Linked SVR records':w.field==='high_risk'?'No matching SVR · Defender score 0–6':'No matching SVR record','small-label'));
    if(group.unknown_user_apps)panel.append(el('p',`${number(group.unknown_user_apps)} ${group.unknown_user_apps===1?'app has':'apps have'} no collected user count. Known counts only.`,'small-label'));
    exportProviders.push(()=>[[w.title,'','Applications',group.apps],[w.title,'','Unique users',group.users]]);pdfProviders.push(()=>({title:w.title,metrics:[{label:'Applications',value:number(group.apps)},{label:'Unique users',value:number(group.users)}]}));
    const open=el('button','View apps','button button-quiet');open.type='button';open.disabled=group.apps==null||!group.records.length;panel.append(open);
    open.onclick=()=>{
      const dialog=el('dialog',null,'dashboard-json-dialog'),header=el('div',null,'heading-actions'),close=el('button','×','button button-quiet');
      dialog.setAttribute('aria-labelledby','ai-detail-title');const title=el('h2',w.title);title.id='ai-detail-title';close.type='button';close.title='Close';close.setAttribute('aria-label','Close');close.onclick=()=>dialog.close();header.append(title,close);dialog.append(header);
      dialog.append(el('p',`${number(group.apps)} applications · ${number(group.users)} unique matched users. Users may appear in more than one application.`));
      const host=el('div');host.id='dashboard-ai-details';dialog.append(host);document.body.append(dialog);
      table('#dashboard-ai-details',group.records.map(r=>({...r,shadow_app_id:r.id})),[['name','Application','text'],['users','Users','number'],['risk_score','Defender score · 10 safest','number'],['svr_records','SVR records','text']],{page_size:10});
      dialog.addEventListener('close',()=>{dialog.remove();open.focus();},{once:true});dialog.showModal();
    };
  }

  function render() {
    if(!data||!definition)return;
    exportProviders=[];pdfProviders=[];readyExports(null);$('#dashboard-capture-exports').replaceChildren();
    const m365=definition.source==='m365-adoption';
    $('#m365-period-field').hidden=!m365;
    $('#dashboard-metrics').classList.toggle('m365-adoption',m365);
    if(m365){
      charts=[];$('#dashboard-content').hidden=false;$('#dashboard-title').textContent=definition.name;$('#dashboard-description').textContent=definition.description;
      $('#dashboard-microsoft-option').hidden=true;$('#dashboard-domain-field').hidden=true;$('#device-filters').hidden=true;
      $('#m365-period').value=definition.options.period;
      $('#dashboard-query-link').href='/insights/m365';$('#dashboard-query-link').textContent='Compare exact captures';
      const captureInfo=data.run_id?'Latest completed '+data.period+' capture · '+data.run_id:'No completed capture for '+data.period;
      $('#m365-period-info').replaceChildren(window.SamHelp.info(captureInfo,'Report period capture information'));
      $('#dashboard-status').textContent=data.run_id?'':captureInfo;
      $('#dashboard-status').hidden=!!data.run_id;
      $('#dashboard-scope').textContent=data.scope;
      const actions=window.M365Dashboard.render($('#dashboard-metrics'),data,definition,api,controller.signal);readyExports(actions.exportCsv,actions.getReport);$('#dashboard-capture-exports').replaceChildren(...actions.captureExports);return;
    }
    charts=[];const migration=definition.source==='migration-readiness',domains=definition.source==='domain-activity',shadow=definition.source==='shadow-ai',executive=definition.source==='portfolio-executive',endpoints=definition.source==='endpoint-inventory',groups=definition.source==='group-activity';
    const summary=migration||shadow||executive||endpoints||groups?data:definition.options.hide_microsoft?data.without_microsoft:data.all_apps;
    const metrics=migration?data.metrics:summary;
    $('#dashboard-content').hidden=false;const grid=$('#dashboard-metrics');grid.replaceChildren();
    $('#dashboard-title').textContent=definition.name;$('#dashboard-description').textContent=definition.description;
    $('#dashboard-microsoft-option').hidden=migration||shadow||executive||endpoints||groups;$('#dashboard-hide-microsoft').checked=definition.options.hide_microsoft!==false;
    $('#dashboard-domain-field').hidden=!domains;
    $('#device-filters').hidden=!endpoints;if(endpoints)window.SamEndpoints.filters($('#device-filters'),definition.options.device_filters||[],filters=>{definition.options.device_filters=filters;load();});
    if(domains){const names=new Set((summary.domains||[]).map(r=>r.domain));if(data.selected_domain)names.add(data.selected_domain);$('#dashboard-domain').replaceChildren(new Option('All domains',''),...[...names].sort().map(name=>new Option(name,name)));$('#dashboard-domain').value=data.selected_domain||'';}
    $('#dashboard-query-link').href=endpoints?'/endpoints':executive?'/?view=portfolio':shadow?'/shadow-ai':domains?'#dashboard-widget-applications':'/insights/query';$('#dashboard-query-link').textContent=endpoints?'Explore Endpoints':executive?'Open portfolio':shadow?'Explore Shadow AI evidence':domains?'View application activity':'Build a detailed report';
    $('#dashboard-status').textContent=groups?`Directory references: ${date(data.from)} – ${date(data.to)}. Sign-ins are app-wide accepted 30-day observations, not group attribution.`:endpoints?'Accepted inventory - device inventory filters apply to every measure. Unknown compliance and risk are excluded from exception counts.':executive?'Current portfolio and saved governance decisions.':shadow?(!data.available?'AI evidence has not been collected.':!data.svr_available?'SVR evidence has not been collected. Verification and shadow classification are unavailable.':`${data.status} · ${date(data.from)} – ${date(data.to)} · ${number(data.unknown_risk_apps)} shadow apps have unknown risk.`):!summary.available?'Overview unavailable: accepted activity summaries or coverage are missing. Review collection status or use Query.':migration?`VALU8 → DSUS · Login evidence ${data.from} through ${data.to} UTC. Identity and workload information uses the latest accepted snapshots.`:`Accepted activity: ${date(summary.from)} – ${date(summary.to)}. Times shown locally; the chart uses UTC days. Partial days contain observed counts only.`;
    for(const w of definition.widgets){
      if(!summary.available&&!['freshness','ai-pane'].includes(w.kind))continue;
      const panel=el('section',null,'card '+(w.kind==='metric'?'dashboard-metric':'dashboard-panel'));panel.dataset.width=w.width;panel.append(el('h2',w.title));grid.append(panel);
      if(w.kind==='ai-pane'){
        aiPane(panel,w);
      }else if(w.kind==='metric'){
        exportProviders.push(()=>[[w.title,'',w.field,metrics[w.field]]]);pdfProviders.push(()=>({title:w.title,metrics:[{label:w.title,value:number(metrics[w.field])}]}));
        panel.append(el('p',number(metrics[w.field]),'dashboard-value'));
        if(groups)continue;
        const link=el('a',endpoints?'View devices':executive?'Open portfolio':migration?'Explore user assessment':domains?'View application activity':'Build a detailed report');link.href=endpoints?'/endpoints':executive?'/?view=portfolio':domains?'#dashboard-widget-applications':'/insights/query?report='+(migration?'migration-readiness':w.field==='active_users'?'daily-users':'daily');if(endpoints){link.href='#';link.onclick=e=>{e.preventDefault();window.SamEndpoints.recordsPopup(w.title,definition.options.device_filters||[],w.field);};}panel.append(link);
      }else if(w.kind==='trend'){
        panel.append(el('p','UTC days. Partial days are shown with an outline.','small-label'));
        const controls=el('div',null,'m365-trend-controls'),label=el('label','Measure','form-field'),select=el('select');select.id=charts.length?'dashboard-measure-'+w.id:'dashboard-measure';
        ['successful_logins','active_users','failed_attempts'].forEach(k=>select.add(new Option(labels[k],k)));select.value=w.field;label.append(select);controls.append(label);panel.append(controls);
        const host=el('div');host.id=charts.length?'dashboard-chart-'+w.id:'dashboard-chart';panel.append(host);
        const draw=()=>{
          const type=w.chart_type||'column',paired=['grouped','stacked','percent','donut'].includes(type),fields=type==='scatter'?['active_users','successful_logins']:paired?['successful_logins','failed_attempts']:[select.value];
          select.disabled=paired||type==='scatter';
          window.SamDashboardCharts.render(host,type,{title:w.title,series:fields.map(f=>labels[f]),exclusive:paired,rows:summary.daily.map(r=>({label:r.date,partial:r.coverage==='Partial',values:fields.map(f=>r[f])}))});
        };window.SamDashboardCharts.picker(controls,definition.source,w,'column',draw);select.onchange=()=>{w.field=select.value;draw();};charts.push(draw);draw();pdfProviders.push(()=>({title:w.title,note:'UTC days. Partial days contain observed counts only.',chart:window.SamDashboardReport.chart(host.querySelector('svg'))}));
        const details=el('details'),tableHost=el('div');tableHost.id='dashboard-widget-'+w.id;details.append(el('summary','Daily values and coverage'),tableHost);panel.append(details);
        table('#'+tableHost.id,summary.daily,['date','coverage','successful_logins','active_users','failed_attempts'].map(k=>[k,labels[k],['date','coverage'].includes(k)?'text':'number']),{title:w.title+' values',page_size:25});
      }else if(w.kind==='breakdown'){
        const rows=(data.breakdowns[w.field]||[]).map(r=>({...r,label:({NotMigrating:'Not migrating',Review:'Needs review'})[r.label]||r.label})),bars=el('div');
        const draw=()=>{const type=w.chart_type||'horizontal',parts=['stacked','percent','donut'].includes(type);window.SamDashboardCharts.render(bars,type,{title:w.title,exclusive:true,series:parts?rows.map(r=>r.label):[groups?'Groups':'Users'],rows:parts?[{label:groups?'Groups':'Users',values:rows.map(r=>r.count)}]:rows.map(r=>({label:r.label,values:[r.count]}))});};
        window.SamDashboardCharts.picker(panel,definition.source,w,'horizontal',draw);panel.append(bars);charts.push(draw);draw();pdfProviders.push(()=>({title:w.title,chart:window.SamDashboardReport.chart(bars.querySelector('svg'))}));
        const host=el('div'),details=el('details');host.id='dashboard-widget-'+w.id;details.append(el('summary','Values and export'),host);panel.append(details);table('#'+host.id,rows,[['label',w.title,'text'],['count',groups?'Groups':'Users','number']],{title:w.title+' values',page_size:25});
        if(groups)continue;
        const link=el('a','Explore user assessment');link.href='/insights/query?report=migration-readiness';panel.append(link);
      }else{
        const host=el('div');host.id='dashboard-widget-'+w.id;panel.append(host);
        const freshness=w.kind==='freshness';
        if(freshness)panel.insertBefore(el('p','Latest accepted source evidence, not live job status. Missing timestamps remain unknown.','small-label'),host);
        const rows=freshness?data.freshness.map(r=>({...r,collected_at:r.collected_at?new Date(r.collected_at).toISOString():null})):w.kind==='domains'?summary.domains.filter(r=>!data.selected_domain||r.domain===data.selected_domain):w.kind==='group-records'?data.records:summary.applications;
        table('#'+host.id,rows,w.columns.map(k=>[k,freshness&&k==='name'?'Source':groupColumns[k]||labels[k],['successful_logins','active_users','active_apps','failed_attempts','owner_unreadable','configured_apps','observed_apps','query_occurrences'].includes(k)?'number':'text']),w);
        if(freshness){const link=el('a',endpoints?'View devices':executive?'Open portfolio':'Open Collection Service');link.href=endpoints?'/endpoints':executive?'/?view=portfolio':'/service';panel.append(link);}
      }
    }
    readyExports(exportGeneric,genericReport);
    $('#dashboard-scope').textContent=data.scope+(migration||shadow||executive||endpoints||groups?'':` Unique users are deduplicated across applications and days. Unattributed application events: ${number(data.unattributed_events)}. Events missing user identity: ${number(data.missing_user_events)}.`);
  }
  async function load() {
    readyExports(null);$('#dashboard-export-status').textContent='';$('#dashboard-capture-exports').replaceChildren();controller?.abort();controller=new AbortController();const ticket=++sequence;
    $('#dashboard-status').hidden=false;$('#m365-period-info').replaceChildren();
    data=null;$('#dashboard-content').hidden=true;$('#dashboard-error').hidden=true;$('#dashboard-scope').textContent='';$('#dashboard-status').textContent='Loading accepted evidence…';$('#dashboard-refresh').disabled=true;
    try{applyBrand();const path=definition.source==='group-activity'?'/api/insights/dashboard/groups?'+new URLSearchParams(Object.fromEntries(Object.entries(definition.options).filter(([,v])=>v!=null))):definition.source==='m365-adoption'?'/api/insights/m365/dashboard?'+new URLSearchParams({period:definition.options.period}):definition.source==='endpoint-inventory'?'/api/insights/dashboard/endpoints?'+new URLSearchParams({filters:JSON.stringify(definition.options.device_filters||[])}):definition.source==='portfolio-executive'?'/api/insights/dashboard/executive':definition.source==='shadow-ai'?'/api/insights/dashboard/shadow-ai':definition.source==='migration-readiness'?'/api/insights/dashboard/migration?days='+definition.options.lookback_days:definition.source==='domain-activity'?'/api/insights/dashboard/domains'+(definition.options.user_domain?'?'+new URLSearchParams({domain:definition.options.user_domain}):''):'/api/insights/dashboard';const result=await api(path,{signal:controller.signal});if(ticket!==sequence)return;data=result;render();}
    catch(e){if(ticket!==sequence)return;$('#dashboard-status').textContent='Dashboard could not be loaded.';$('#dashboard-error').textContent=e.message;$('#dashboard-error').hidden=false;}
    finally{if(ticket===sequence)$('#dashboard-refresh').disabled=false;}
  }
  function validate(raw){
    if(raw.length>64000)throw Error('Keep dashboard definitions below 64 KB.');
    const d=JSON.parse(raw),keys=(o,allowed)=>{if(!o||typeof o!=='object'||Array.isArray(o)||Object.keys(o).some(k=>!allowed.includes(k)))throw Error('Unsupported JSON field or object.');};
    keys(d,['schema_version','name','description','source','options','widgets','theme']);validateTheme(d.theme);
    if(d.schema_version!==1||typeof d.name!=='string'||!d.name.trim()||d.name.length>100||typeof d.description!=='string'||d.description.length>500||!Array.isArray(d.widgets)||!d.widgets.length||d.widgets.length>16)throw Error('Use schema version 1, a name, description and 1–16 widgets.');
    if(!['application-activity','domain-activity','migration-readiness','shadow-ai','portfolio-executive','endpoint-inventory','m365-adoption','group-activity'].includes(d.source))throw Error('Unsupported data source.');
    const m365=d.source==='m365-adoption',migration=d.source==='migration-readiness',domains=d.source==='domain-activity',shadow=d.source==='shadow-ai',executive=d.source==='portfolio-executive',endpoints=d.source==='endpoint-inventory',groups=d.source==='group-activity';keys(d.options,groups?['lookback_days','group_origin']:m365?['period']:endpoints?['device_filters']:shadow||executive?[]:migration?['lookback_days']:domains?['hide_microsoft','user_domain']:['hide_microsoft']);
    if(m365&&!['D7','D30','D90','D180'].includes(d.options.period))throw Error('Choose period D7, D30, D90 or D180.');
    if(d.options.user_domain!==undefined&&(typeof d.options.user_domain!=='string'||!(/^(?:unknown|(?=.{1,253}$)[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+)$/i).test(d.options.user_domain)))throw Error('Choose an exact UPN domain or Unknown.');
    if(groups&&(workspace!=='DSUS'||(d.options.lookback_days!==undefined&&![7,30,90].includes(d.options.lookback_days))||(d.options.group_origin!==undefined&&!groupOrigins.includes(d.options.group_origin))))throw Error('Choose a DSUS Group Activity view, a supported origin, and a 7, 30 or 90 day query window.');
    if(!groups&&!m365&&!shadow&&!executive&&!endpoints&&(migration?![7,30,90].includes(d.options.lookback_days):typeof d.options.hide_microsoft!=='boolean'))throw Error('Use lookback_days 7/30/90 for migration, or hide_microsoft true/false for activity.');
    if(migration&&workspace!=='DSUS')throw Error('VALU8 to DSUS views belong in DSUS.');
    if(endpoints&&d.options.device_filters!==undefined){const fs=d.options.device_filters;if(!Array.isArray(fs)||fs.length>12)throw Error('Use up to 12 device inventory filters.');const cols=window.SamEndpoints.columns('devices');for(const f of fs){if(!cols.some(c=>c.key===f.column)||!['text','boolean','number'].includes(f.type)||!['contains','eq','starts','empty','notempty','gt','lt','ge','le'].includes(f.op)||typeof f.value!=='string')throw Error('Invalid device inventory filter.');}}
    const seen=new Set();
    for(const w of d.widgets){
      keys(w,['id','kind','title','width','field','columns','page_size','chart_type']);
      if(w.chart_type!=null&&!window.SamDashboardCharts.allowed(d.source,w).includes(w.chart_type))throw Error('Unsupported chart type for this widget.');
      if(typeof w.id!=='string'||!/^[A-Za-z0-9_-]{1,50}$/.test(w.id)||seen.has(w.id)||typeof w.title!=='string'||!w.title.trim()||w.title.length>100||!['quarter','third','half','full'].includes(w.width))throw Error('Each widget needs a unique simple ID, title and quarter/third/half/full width.');seen.add(w.id);
      const allowed=m365?(w.kind==='m365-section'?['messaging','adoption','clients','sharepoint','storage','availability','trend','provenance']:null):w.kind==='freshness'?['name','status','collected_at']:groups?({metric:groupMeasures,breakdown:['origin','group_type'],'group-records':Object.keys(groupColumns)}[w.kind]):endpoints?(w.kind==='metric'?['devices','intune','defender','both','noncompliant','high_risk']:null):executive?(w.kind==='metric'?['assets','active_assets','accepted_matches','attested_owners','open_findings','critical_findings']:null):shadow?(w.kind==='ai-pane'?['verified','shadow','high_risk']:null):w.kind==='domains'&&domains?['domain','successful_logins','active_users','active_apps','failed_attempts']:migration?({metric:['users','connected','unmatched','ambiguous','not_migrating','users_with_app_gaps'],breakdown:['readiness','match_status','disposition']}[w.kind]):({metric:['successful_logins','active_users','active_apps','failed_attempts'],trend:['successful_logins','active_users','failed_attempts'],applications:['name','successful_logins','active_users','failed_attempts']}[w.kind]);
      if(!allowed)throw Error('Unsupported widget kind for this source.');
      if(['applications','domains','freshness','group-records'].includes(w.kind)){if(!Array.isArray(w.columns)||!w.columns.length||w.columns.some(k=>!allowed.includes(k))||new Set(w.columns).size!==w.columns.length||![10,25,50].includes(w.page_size)||w.field!==undefined)throw Error('Tables require unique supported columns and page_size 10/25/50.');}
      else if(!allowed.includes(w.field)||w.columns!==undefined||w.page_size!==undefined)throw Error('Choose a supported field for this metric/chart.');
    }
    return d;
  }
  async function select(id,initial=false){
    selected=catalog.views.find(v=>v.id===id);if(!selected)throw Error('Saved dashboard was not found in this workspace. Choose a view from the list.');
    definition=structuredClone(selected.definition);validate(JSON.stringify(definition));$('#dashboard-view').value=id;
    const u=new URL(location.href);u.searchParams.set('view',id);if(initial&&u.searchParams.has('microsoft')&&!['migration-readiness','shadow-ai','portfolio-executive','endpoint-inventory','m365-adoption','group-activity'].includes(definition.source))definition.options.hide_microsoft=u.searchParams.get('microsoft')!=='include';else u.searchParams.delete('microsoft');if(initial&&u.searchParams.has('domain')&&definition.source==='domain-activity'){definition.options.user_domain=u.searchParams.get('domain');validate(JSON.stringify(definition));}else u.searchParams.delete('domain');history.replaceState(null,'',u);
    await load();
  }
  async function views(id,initial=false){
    catalog=await api('/api/insights/dashboard-views');$('#dashboard-view').replaceChildren(...catalog.views.map(v=>new Option(v.definition.name+(v.builtin?' · Built-in':' · Shared'),v.id)));await select(id||catalog.views[0]?.id,initial);
  }
  const message=text=>$('#dashboard-json-status').textContent=text;
  $('#dashboard-json-open').onclick=()=>{if(!definition)return;$('#dashboard-json').value=JSON.stringify(definition,null,2);$('#dashboard-json-save').disabled=!catalog.can_manage;$('#dashboard-json-update').disabled=!catalog.can_manage||selected.builtin;message(catalog.can_manage?'Saved definitions are shared in '+workspace+'. Data permissions are checked each time the view runs.':'Read-only access. You can preview or download JSON; saving requires Insights dashboard management permission.');$('#dashboard-json-dialog').showModal();};
  $('#dashboard-json-close').onclick=()=>$('#dashboard-json-dialog').close();$('#dashboard-json-dialog').addEventListener('close',()=>$('#dashboard-json-open').focus());
  $('#dashboard-json-validate').onclick=()=>{try{validate($('#dashboard-json').value);message('Valid dashboard definition. No data or saved view changed.');}catch(e){message(e.message);}};
  $('#dashboard-json-preview').onclick=async()=>{try{definition=validate($('#dashboard-json').value);$('#dashboard-json-dialog').close();await load();$('#dashboard-status').hidden=false;$('#dashboard-status').textContent+=' Preview only — not saved.';}catch(e){message(e.message);}};
  $('#dashboard-json-download').onclick=()=>{try{const d=validate($('#dashboard-json').value),url=URL.createObjectURL(new Blob([JSON.stringify(d,null,2)],{type:'application/json'})),a=el('a');a.href=url;a.download=window.SamTable.reportFilename(workspace,d.name,'json');a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);}catch(e){message(e.message);}};
  $('#dashboard-json-file').onchange=async e=>{try{const file=e.target.files[0];if(!file)return;if(file.size>64000)throw Error('Keep definitions below 64 KB.');const raw=await file.text();validate(raw);$('#dashboard-json').value=JSON.stringify(JSON.parse(raw),null,2);message('JSON loaded for review. Preview or save to apply it.');}catch(e){message(e.message);}finally{e.target.value='';}};
  async function save(copy){
    const buttons=[$('#dashboard-json-save'),$('#dashboard-json-update')];buttons.forEach(b=>b.disabled=true);
    try{const d=validate($('#dashboard-json').value),result=await api('/api/insights/dashboard-views'+(copy?'':'/'+selected.id),{method:copy?'POST':'PUT',headers:{'Content-Type':'application/json','X-Requested-With':'software-asset-manager'},body:JSON.stringify({definition:d,version:copy?0:selected.version})});$('#dashboard-json-dialog').close();await views(result.id);$('#dashboard-status').hidden=false;$('#dashboard-status').textContent+=' Saved in '+workspace+'.';}
    catch(e){message(e.message);}finally{buttons[0].disabled=!catalog.can_manage;buttons[1].disabled=!catalog.can_manage||selected.builtin;}
  }
  $('#dashboard-json-save').onclick=()=>save(true);$('#dashboard-json-update').onclick=()=>save(false);
  $('#dashboard-view').onchange=()=>select($('#dashboard-view').value).catch(e=>{data=null;$('#dashboard-content').hidden=true;$('#dashboard-error').hidden=false;$('#dashboard-error').textContent=e.message;});
  $('#m365-period').onchange=()=>{if(definition.source==='m365-adoption'){definition.options.period=$('#m365-period').value;load();}};
  $('#dashboard-refresh').onclick=()=>{if(definition)load();};
  $('#dashboard-domain').onchange=()=>{const value=$('#dashboard-domain').value,u=new URL(location.href);if(value)u.searchParams.set('domain',value);else u.searchParams.delete('domain');u.searchParams.set('view','domains');history.replaceState(null,'',u);select('domains',true).catch(e=>{$('#dashboard-content').hidden=true;$('#dashboard-error').hidden=false;$('#dashboard-error').textContent=e.message;});};
  $('#dashboard-hide-microsoft').onchange=()=>{definition.options.hide_microsoft=$('#dashboard-hide-microsoft').checked;const u=new URL(location.href);u.searchParams.set('microsoft',definition.options.hide_microsoft?'hide':'include');history.replaceState(null,'',u);render();};
  window.addEventListener('resize',()=>charts.forEach(draw=>draw()));
  views(new URL(location.href).searchParams.get('view'),true).catch(e=>{$('#dashboard-status').textContent='Dashboard could not be loaded.';$('#dashboard-error').textContent=e.message;$('#dashboard-error').hidden=false;});
})();
