"use strict";
(() => {
  const periods=['D7','D30','D90','D180'], colors=['var(--dashboard-series-1,#5575c7)','var(--dashboard-series-2,#1b8f63)','var(--dashboard-series-3,#b4541a)','var(--dashboard-series-4,#9755a3)'];
  const el=(tag,text,cls)=>{const n=document.createElement(tag);if(text!=null)n.textContent=String(text);if(cls)n.className=cls;return n;};
  const num=v=>v==null?'Unavailable':Number(v).toLocaleString();
  const date=v=>v?new Date(v).toLocaleString():'Unknown';
  const groups={
    messaging:[
      ['teams_user','Team Chat Message Count','Team chat messages','User-level Microsoft report count.'],
      ['teams_user','Private Chat Message Count','Private chat messages','Includes private chat activity.'],
      ['teams_team','Reactions','Team reactions','Team-level reaction counts.'],
      ['teams_user','Call Count','Calls reported per user','User call counts; not unique organization-wide calls.'],
      ['teams_user','Meetings Organized Count','Meetings organized per user','User-level meeting counts.'],
      ['teams_user','Meetings Attended Count','Meeting attendances','Not unique meetings or distinct participants.']
    ],
    adoption:[
      ['teams_user',null,'Users in Teams activity report','Presence in the report is not proof of activity.'],
      ['teams_team',null,'Teams in activity report','Distinct reported team identities.'],
      ['sharepoint_user',null,'Users in SharePoint activity report','Not a tenant-wide active-user total.'],
      ['sharepoint_site',null,'SharePoint sites in report','Distinct reported sites.']
    ],
    sharepoint:[
      ['sharepoint_user','Viewed Or Edited File Count','Files viewed or edited per user','The same file may count for several people.'],
      ['sharepoint_user','Synced File Count','Files synced per user','User-level file counts.'],
      ['sharepoint_user','Shared Internally File Count','Files shared internally per user','Not unique organization-wide files.'],
      ['sharepoint_user','Shared Externally File Count','Files shared externally per user','Not a count of external organizations.'],
      ['sharepoint_site','Page View Count','Page views','Site-level page views.'],
      ['sharepoint_site','Active File Count','Active files','Reported site-level active file counts.']
    ],
    storage:[
      ['sharepoint_site','Storage Used (Byte)','SharePoint storage','Reported storage state, not new storage during the period.'],
      ['sharepoint_site','File Count','SharePoint files','Reported file inventory.'],
      ['onedrive','Storage Used (Byte)','OneDrive storage','Reported storage state.'],
      ['onedrive','Active File Count','OneDrive active files','Reported active file count.'],
      ['exchange','Storage Used (Byte)','Mailbox storage','Reported storage state.'],
      ['exchange','Item Count','Mailbox items','Reported item inventory.']
    ]
  };
  function value(report,field){
    if(!report||report.snapshot?.Status!=='Captured'||report.summary?.error||report.summary?.row_count!==report.snapshot?.RowCount)return null;
    if(field==null)return report.summary.invalid_identity_rows===0?report.summary.identity_count:null;
    return report.summary.metrics?.[field]?.value??null;
  }
  function format(v,field){
    if(v==null)return 'Unavailable';
    if(field?.includes('(Byte)')){let n=Number(v),i=0;const units=['B','KiB','MiB','GiB','TiB','PiB'];while(n>=1024&&i<units.length-1){n/=1024;i++;}return n.toLocaleString(undefined,{maximumFractionDigits:1})+' '+units[i];}
    return num(v);
  }
  function trendPoints(result){
    return (result.points||[]).map(p=>({period:p.snapshot.ReportPeriod,at:p.snapshot.CollectedAt,refresh:(p.snapshot.ReportRefreshDates||[]).join(', '),snapshot:p.snapshot.id,
      value:p.summary.row_count===p.snapshot.RowCount?p.summary.metrics?.[result.metric]?.value??null:null})).filter(p=>periods.includes(p.period));
  }
  function download(rows,name){
    const cell=v=>'"'+String(v??'').replace(/^[=+@-]/,"'$&").replaceAll('"','""')+'"';
    const url=URL.createObjectURL(new Blob([rows.map(r=>r.map(cell).join(',')).join('\r\n')],{type:'text/csv;charset=utf-8'})),a=el('a');a.href=url;a.download=name;a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
  }
  function lookbackDate(period,point){
    if(!periods.includes(period)||!/^\d{4}-\d{2}-\d{2}$/.test(point?.refresh||''))return null;
    const end=new Date(point.refresh+'T00:00:00Z');
    if(!Number.isFinite(end.getTime())||end.toISOString().slice(0,10)!==point.refresh)return null;
    end.setUTCDate(end.getUTCDate()-Number(period.slice(1)));
    return end.toISOString().slice(0,10);
  }
  function chart(host,points,title){
    const svg=(tag,attrs,text)=>{const n=document.createElementNS('http://www.w3.org/2000/svg',tag);for(const [k,v] of Object.entries(attrs))n.setAttribute(k,String(v));if(text!=null)n.textContent=text;return n;};
    const rows=latestPeriods(points),max=Math.max(1,...rows.map(r=>r.point?.value??0));
    const root=svg('svg',{viewBox:'0 0 920 365',role:'img','aria-label':title+' by reporting period. Dates are lookback markers calculated from Microsoft refresh dates, not dates of individual activity.',class:'m365-chart',stroke:'none','stroke-width':0});
    root.append(svg('title',{},title+' · latest value for each reporting period'));
    const y=v=>250-205*Number(v)/max;
    for(let i=0;i<=4;i++){
      const v=max*i/4;
      root.append(svg('line',{x1:80,x2:900,y1:y(v),y2:y(v),class:'m365-chart-grid','stroke-width':1}),svg('text',{x:72,y:y(v)+4,'text-anchor':'end'},title.includes('(Byte)')?format(v,title):new Intl.NumberFormat(undefined,{notation:'compact'}).format(v)));
    }
    rows.forEach(({period,point},i)=>{
      const center=182+i*202,value=point?.value??null,back=lookbackDate(period,point);
      const label=Number(period.slice(1))+' days';
      if(value!=null){
        const bar=svg('rect',{x:center-48,y:y(value),width:96,height:250-y(value),fill:colors[i],class:'m365-period-bar','data-period':period});
        bar.append(svg('title',{},label+': '+format(value,title)+' · Microsoft refreshed '+(point.refresh||'Unknown')+' · captured '+date(point.at)));root.append(bar);
      }
      root.append(svg('text',{x:center,y:value==null?238:Math.max(24,y(value)-10),'text-anchor':'middle'},format(value,title)));
      root.append(svg('text',{x:center,y:283,'text-anchor':'middle'},label));
      const marker=back?new Intl.DateTimeFormat(undefined,{month:'short',day:'numeric',year:'numeric',timeZone:'UTC'}).format(new Date(back+'T00:00:00Z')):'Date unavailable';
      root.append(svg('text',{x:center,y:305,'text-anchor':'middle'},marker));
      root.append(svg('text',{x:center,y:324,'text-anchor':'middle'},back?'before report refresh':''));
    });
    host.append(root,el('p','Dates mark 7, 30, 90 and 180 days before each report’s Microsoft refresh date. Bars show each reporting window’s latest value, not activity measured on the date beneath it. Missing or mixed refresh dates remain unavailable.','m365-note'));
  }
  function latestPeriods(points){
    return periods.map(period=>({period,point:points.filter(p=>p.period===period&&Number.isFinite(Date.parse(p.at))).sort((a,b)=>Date.parse(b.at)-Date.parse(a.at))[0]||null}));
  }
  function periodCards(host,points,metric){
    const cards=el('div',null,'m365-cards m365-period-values');
    latestPeriods(points).forEach(({period,point},i)=>{
      const card=el('div',null,'m365-card');card.style.borderTopColor=colors[i];
      card.append(el('h3',period+' latest capture'),el('p',format(point?.value??null,metric),'m365-value'));
      card.append(el('p',point?'Captured '+date(point.at):'No capture for this period.','m365-note'));
      if(point)card.append(el('p','Microsoft refreshed '+(point.refresh||'Unknown'),'m365-note'));
      cards.append(card);
    });
    host.append(cards);
  }
  function simpleTable(host,columns,rows){
    const wrap=el('div',null,'m365-provenance'),t=el('table'),head=el('thead'),tr=el('tr'),body=el('tbody');
    columns.forEach(c=>tr.append(el('th',c)));head.append(tr);for(const row of rows){const r=el('tr');row.forEach(v=>r.append(el('td',v??'Unavailable')));body.append(r);}t.append(head,body);wrap.append(t);host.append(wrap);
  }
  function render(host,data,definition,api,signal){
    host.replaceChildren();host.classList.add('m365-adoption');
    const reports=Object.fromEntries(data.reports.map(r=>[r.report,r])),badges=el('div',null,'m365-badges'),exports=[],captureExports=[],pdfSections=[],pending=[];
    for(const product of ['teams','sharepoint','onedrive','exchange']){const badge=el('span',null,'m365-product-badge'),logo=el('img');logo.src='/service/assets/'+product+'-product.svg';logo.alt={teams:'Microsoft Teams',sharepoint:'Microsoft SharePoint',onedrive:'Microsoft OneDrive',exchange:'Microsoft Exchange'}[product];logo.title=logo.alt;logo.width=logo.height=32;badge.append(logo);badges.append(badge);}const periodBadge=el('span',data.period+' · '+data.period.slice(1)+'-day report','m365-period-badge');badges.append(periodBadge);host.append(badges);
    for(const w of definition.widgets){
      const pdfSection={title:w.field==='trend'?'Latest usage by report period':w.title};pdfSections.push(()=>pdfSection);
      const section=el('section',null,'m365-section');section.append(el('h2',w.field==='trend'&&w.title==='Usage trend across all periods'?'Latest usage by report period':w.title));host.append(section);
      if(groups[w.field]){
        const cards=el('div',null,'m365-cards');section.append(cards);pdfSection.metrics=[];
        for(const [id,field,title,note] of groups[w.field]){
          const report=reports[id],v=value(report,field),card=el('div',null,'m365-card');
          card.append(el('h3',title),el('p',format(v,field),'m365-value'),el('p',note,'m365-note'));
          const missing=report?.summary?.metrics?.[field]?.missing_rows;
          if(v==null)card.append(el('p',report?.summary?.error||((missing>0)?num(missing)+' rows have missing values or invalid identities.':'No validated value in this capture.'),'m365-note'));
          card.append(el('p','Refreshed '+(report?.snapshot?.ReportRefreshDates||[]).join(', '),'m365-note'));cards.append(card);
          pdfSection.metrics.push({label:title,value:format(v,field),note:note+(v==null?' No validated value in this capture.':''),refreshed:(report?.snapshot?.ReportRefreshDates||[]).join(', ')});
          exports.push([title,data.period,v,field?.includes('(Byte)')?'bytes':'count',report?.snapshot?.id,report?.snapshot?.CollectedAt,(report?.snapshot?.ReportRefreshDates||[]).join('; ')]);
        }
      }else if(w.field==='clients'){
        const report=reports.teams_device,rows=(report?.catalog?.metrics||[]).map(m=>({field:m.id,name:m.id.replace('Used ',''),value:value(report,m.id)})),max=Math.max(1,...rows.map(r=>r.value??0)),bars=el('div',null,'m365-bars');
        for(const row of rows){const line=el('div',null,'m365-bar'),bar=el('progress');bar.max=max;if(row.value!=null)bar.value=row.value;else bar.hidden=true;bar.setAttribute('aria-label',row.name+': '+num(row.value));line.append(el('span',row.name),bar,el('strong',num(row.value)));bars.append(line);
          exports.push([row.name+' users',data.period,row.value,'users',report?.snapshot?.id,report?.snapshot?.CollectedAt,(report?.snapshot?.ReportRefreshDates||[]).join('; ')]);
        }const drawClients=()=>window.SamDashboardCharts.render(bars,w.chart_type||'horizontal',{title:w.title,series:['Users'],rows:rows.map(r=>({label:r.name,values:[r.value]}))});window.SamDashboardCharts.picker(section,'m365-adoption',w,'horizontal',drawClients);drawClients();section.append(bars,el('p','Users using each Teams client in the selected window. People can appear on multiple clients. These are not physical devices or active user-days.','m365-note'));
      pdfSections[pdfSections.length-1]=()=>({...pdfSection,note:'Users using each Teams client. People can appear on multiple clients; these are not physical devices.',chart:window.SamDashboardReport.chart(bars.querySelector('svg')),headings:['Client','Users'],rows:rows.map(r=>[r.name,num(r.value)])});
      }else if(w.field==='availability'){
        pdfSection.note='DAU, DAU/MAU stickiness, Copilot activity, integrations, workflows and billable seats are not supplied by these report archives.';
        section.append(el('p','DAU, DAU/MAU stickiness, Copilot activity, approved integrations, workflow usage and billable seats are not supplied by these seven report archives. Additional sources are required.','m365-note'));
      }else if(w.field==='trend'){
        const controls=el('div',null,'m365-trend-controls'),reportLabel=el('label','Report'),reportSelect=el('select'),metricLabel=el('label','Metric'),metricSelect=el('select'),status=el('p',null,'m365-note'),legend=el('div',null,'m365-legend'),plot=el('div'),details=el('details'),values=el('div'),exportButton=el('button','Export captures CSV','button button-quiet');
        exportButton.type='button';exportButton.disabled=true;reportLabel.append(reportSelect);metricLabel.append(metricSelect);controls.append(reportLabel,metricLabel);captureExports.push(exportButton);details.append(el('summary','All retained captures and dates'),values);
        periods.forEach((p,i)=>{const n=el('span',p);n.style.borderColor=colors[i];legend.append(n);});
        for(const r of data.reports)reportSelect.add(new Option(r.catalog.label,r.report));
        section.append(controls,legend,status,plot,details,el('p','Period bars use the latest capture; lines and heatmaps use retained capture times. The windows overlap: do not add the bars together or interpret a larger 180-day value as growth. Storage and inventory metrics describe reported state. All retained captures remain available below and in the CSV.','m365-note'));
        let generation=0,request,latest=null,task=Promise.resolve(),inputKey=null;
        const selectedLabel=()=>reports[reportSelect.value].catalog.label;
        pending.push(()=>task);
        pdfSections[pdfSections.length-1]=()=>{if(!latest)throw Error('Wait for the selected period comparison to load successfully before exporting.');const history=['line','heatmap'].includes(w.chart_type);return {...pdfSection,title:latest.label+' · '+latest.metric,note:(history?'Chart shows retained capture times, not activity dates. Series: D7, D30, D90, D180. ':'Dates are lookback markers before Microsoft refresh, not historical measurements. ')+'Table shows the latest capture per window. Windows overlap and must not be added. Storage describes reported state; equal values across periods can be valid.',chart:window.SamDashboardReport.chart(plot.querySelector('svg')),headings:['Period / lookback','Value','Microsoft refreshed','Captured'],rows:latestPeriods(latest.points).map(({period,point})=>[period+' / '+(lookbackDate(period,point)||'Unknown'),format(point?.value,latest.metric),point?.refresh||'Unknown',point?date(point.at):'Unavailable'])};};
        const drawTrend=()=>{if(!latest)return;plot.replaceChildren();const {points,metric,label}=latest;plot.append(el('h3',label+' · '+metric,'m365-selected-report'));periodCards(plot,points,metric);const type=w.chart_type||'column';status.textContent=label+' · '+(['line','heatmap'].includes(type)?points.length+' retained capture observations':'Latest capture for each period')+' · '+metric;if(type==='column'){chart(plot,points,metric);return;}
          if(type==='horizontal'){const chartHost=el('div');plot.append(chartHost);window.SamDashboardCharts.render(chartHost,type,{title:metric,series:[metric],rows:latestPeriods(points).map(({period,point})=>({label:period.slice(1)+' days · '+(lookbackDate(period,point)||'date unavailable'),values:[point?.value??null]}))});plot.append(el('p','Dates are lookback markers before Microsoft refresh, not dates of individual activity. Windows overlap.','m365-note'));return;}
          const dates=[...new Set(points.map(p=>p.at).filter(at=>Number.isFinite(Date.parse(at))))].sort((a,b)=>Date.parse(a)-Date.parse(b));
          const chartHost=el('div');plot.append(chartHost);window.SamDashboardCharts.render(chartHost,type,{title:metric+' by capture time',series:periods,rows:dates.map(at=>({label:new Intl.DateTimeFormat(undefined,{month:'short',day:'numeric',hour:'numeric',minute:'2-digit'}).format(new Date(at)),values:periods.map(period=>points.find(p=>p.at===at&&p.period===period)?.value??null)}))});plot.append(el('p','Capture times are archive observations, not activity dates. Missing period captures remain gaps.','m365-note'));
        };
        window.SamDashboardCharts.picker(controls,'m365-adoption',w,'column',drawTrend);
        signal?.addEventListener('abort',()=>request?.abort(),{once:true});
        async function loadTrend(){request?.abort();request=new AbortController();const ticket=++generation,report=reportSelect.value,metric=metricSelect.value,label=selectedLabel();latest=null;plot.replaceChildren();values.replaceChildren();exportButton.disabled=true;status.textContent='Loading '+label+' · '+metric+'…';
          try{const result=await api('/api/insights/m365/trend?'+new URLSearchParams({report,metric}),{signal:request.signal});if(ticket!==generation||signal?.aborted)return;
            if(result.report!==report||result.metric!==metric||(result.points||[]).some(p=>p.snapshot?.Report!==report))throw Error('The response does not match the selected report. Retry the selection.');
            const points=trendPoints(result);latest={points,metric,label,report};drawTrend();
            const rows=points.map(p=>[p.period,date(p.at),p.refresh,format(p.value,metric),p.snapshot]);simpleTable(values,['Period','Captured','Microsoft refreshed','Value','Snapshot'],rows);
            exportButton.disabled=false;exportButton.onclick=()=>download([['Report','Metric','Period','Captured','Microsoft refreshed','Value','Snapshot'],...points.map(p=>[label,metric,p.period,p.at,p.refresh,p.value,p.snapshot])],window.SamDashboardReport.filename(definition.name,'D7-D30-D90-D180','csv',label+' - '+metric));
          }catch(e){if(ticket!==generation||signal?.aborted)return;status.textContent='Period comparison unavailable: '+e.message;}
        }
        const start=()=>{task=loadTrend();return task;};
        const setMetrics=()=>{const previous=metricSelect.value,metrics=reports[reportSelect.value].catalog.metrics;metricSelect.replaceChildren(...metrics.map(m=>new Option(m.id,m.id)));if(metrics.some(m=>m.id===previous))metricSelect.value=previous;return start();};
        const input=kind=>{inputKey=kind+':'+reportSelect.value+':'+metricSelect.value;return kind==='report'?setMetrics():start();};
        const change=kind=>{const key=kind+':'+reportSelect.value+':'+metricSelect.value;if(inputKey===key){inputKey=null;return task;}inputKey=null;return kind==='report'?setMetrics():start();};
        reportSelect.oninput=()=>{const p=input('report');inputKey='report:'+reportSelect.value+':'+metricSelect.value;return p;};reportSelect.onchange=()=>change('report');metricSelect.oninput=()=>input('metric');metricSelect.onchange=()=>change('metric');setMetrics();
      }else if(w.field==='provenance'){
        pdfSection.note=data.scope;pdfSection.headings=['Report / status','Rows','Refreshed','Captured'];pdfSection.widths=['*',40,70,105];pdfSection.rows=data.reports.map(r=>[r.catalog.label+' / '+(r.snapshot?.Status||'Unavailable'),r.snapshot?.RowCount,(r.snapshot?.ReportRefreshDates||[]).join(', '),date(r.snapshot?.CollectedAt)]);
        section.append(el('p',data.scope,'m365-note'));
        simpleTable(section,['Report','Status','Period','Rows','Microsoft refreshed','Captured','Snapshot'],data.reports.map(r=>[r.catalog.label,r.snapshot?.Status||'Unavailable',data.period,r.snapshot?.RowCount,(r.snapshot?.ReportRefreshDates||[]).join(', '),date(r.snapshot?.CollectedAt),r.snapshot?.id]));
        section.append(el('p','Daily collection uses D7. Retention keeps 30 latest daily jobs plus 51 older Sunday jobs; initial D30/D90/D180 captures are retained separately. Metrics sum validated unique report entities. Overlapping windows, team populations and user-level file/meeting counts must not be added into organization-wide distinct totals.','m365-note'));
      }
    }
    return {captureExports,getReport:async()=>{const tasks=pending.map(f=>f());await Promise.all(tasks);if(signal?.aborted||pending.some((f,i)=>f()!==tasks[i]))throw Error('Report selection changed. Please export again.');return {products:true,period:data.period,capture:data.run_id,sections:pdfSections.map(f=>f()),scope:definition.widgets.some(w=>w.field==='provenance')?null:data.scope};},exportCsv:()=>download([['Metric','Period','Value','Unit','Snapshot','Captured','Microsoft refreshed'],...exports],window.SamDashboardReport.filename(definition.name,data.period,'csv'))};
  }
  window.M365Dashboard={render,value,format,trendPoints,latestPeriods,lookbackDate};
})();
