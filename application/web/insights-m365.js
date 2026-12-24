(() => {
  'use strict';
  const $ = id => document.getElementById(`m365-${id}`);
  const el = (tag, text) => { const e = document.createElement(tag); if (text !== undefined) e.textContent = text; return e; };
  const columns = [['label','User, team or site','text'],['entity','Report identity','text'],['baseline','Baseline','number'],['current','Current','number'],['delta','Change','number'],['percent','Change %','number'],['status','Comparison status','text']].map(([key,label,type])=>({key,label,type,get:r=>r[key]}));
  const format = v => v === null || v === undefined ? '—' : typeof v === 'number' ? v.toLocaleString(undefined,{maximumFractionDigits:2}) : String(v);
  const bytes = v => v === null || v === undefined ? 'Not measured' : `${(v/1e6).toLocaleString(undefined,{maximumFractionDigits:2})} MB`;
  let catalog, snapshots=[], cursor=null, page=1, result=null, revision=0, captureRevision=0, controller, exportController;
  const key = () => `m365:${window.samTenant||'DSUS'}:${$('report').value}:${$('metric').value}`;
  async function api(path, params={}, signal) {
    const response=await fetch(`/api/insights/m365/${path}?${new URLSearchParams(params)}`,{signal});
    let data; try { data=await response.json(); } catch { throw Error(`Report service returned HTTP ${response.status}. Retry refresh.`); }
    if(!response.ok)throw Error(data.error||data.message||`Report service returned HTTP ${response.status}`);
    return data;
  }
  function error(e) { $('error').textContent=e.message; $('error').hidden=false; }
  function clear() {
    revision++; controller?.abort(); exportController?.abort(); result=null;
    $('result').hidden=true; $('error').hidden=true; $('csv').disabled=true; $('pdf').disabled=true;
    $('prev').disabled=true; $('next').disabled=true; $('export-status').textContent='';
  }
  function params() {
    const q=SamTable.query(key());
    return {baseline:$('baseline').value,current:$('current').value,metric:$('metric').value,filters:JSON.stringify(q.filters),sort:q.sort||'label',direction:q.direction};
  }
  function options() {
    const prior=[$('baseline').value,$('current').value];
    for(const id of ['baseline','current']) {
      $(id).replaceChildren();
      for(const s of snapshots) $(id).add(new Option(`${s.CollectedAt} · ${s.ReportPeriod} · ${s.WeeklyEligible?"Sunday morning · ":""}${s.Status} · refresh ${(s.ReportRefreshDates||[]).join(', ')||'unknown'}`,s.id));
    }
    $('current').value=snapshots.some(s=>s.id===prior[1])?prior[1]:(snapshots[0]?.id||'');
    $('baseline').value=snapshots.some(s=>s.id===prior[0])?prior[0]:(snapshots[1]?.id||snapshots[0]?.id||'');
  }
  async function captures(more=false) {
    clear(); const ticket=++captureRevision;
    $('status').textContent='Loading retained captures…'; $('more').disabled=true;
    if(!more){snapshots=[];cursor=null;$('baseline').replaceChildren();$('current').replaceChildren();}
    try {
      const q={report:$('report').value}; if($('period').value)q.period=$('period').value;if(more&&cursor)q.before=cursor;
      const data=await api('snapshots',q);
      if(ticket!==captureRevision)return;
      snapshots.push(...data.snapshots);cursor=data.next_cursor; options();
      $('more').hidden=!cursor;
      if(!snapshots.length){$('status').textContent='No retained captures for this report and period. Collection must publish a snapshot before it can be compared.';return;}
      page=1;await compare();
    } catch(e){if(ticket===captureRevision){$('status').textContent='Captures could not be loaded.';error(e);}}
    finally{if(ticket===captureRevision)$('more').disabled=false;}
  }
  function configure() { SamTable.configure(key(),columns,[],()=>{page=1;compare();},true); }
  async function compare() {
    clear(); if(!$('baseline').value||!$('current').value)return;
    configure(); const ticket=revision; controller=new AbortController();
    $('status').textContent='Comparing retained captures…';
    try {
      const data=await api('compare',{...params(),page,page_size:50},controller.signal);
      if(ticket!==revision)return;
      result=data; $('result').hidden=false;
      const provenance=s=>`${s.ReportPeriod} captured ${s.CollectedAt}; refreshed ${(s.ReportRefreshDates||[]).join(', ')||'unknown'}; ${s.Status}; ${bytes(s.PayloadBytes)} payload${s.WeeklyEligible?`; Sunday job scheduled ${s.ScheduledAt} (America/Chicago)`:""}`;
      $('provenance').textContent=`Baseline: ${provenance(data.baseline)}. Current: ${provenance(data.current)}.`;
      $('warnings').textContent=data.warnings.join(' ');$('scope').textContent=`${data.scope} Unit: ${data.metric.unit}.`;
      $('summary').replaceChildren();
      if(data.available) {
        const s=data.summary;
        for(const [label,value] of [['Baseline known total',s.baseline_total],['Current known total',s.current_total],['Change for comparable entities',s.matched_delta],['Comparable entities',s.comparable]]) {
          const card=el('section');card.className='dashboard-panel';card.append(el('p',label),el('h2',format(value)));$('summary').append(card);
        }
        $('summary').append(el('p',`Known metric values: ${s.baseline_known} baseline / ${s.current_known} current. Totals and comparable changes cover all filtered results.`));
      }
      const table=$('table'),head=table.querySelector('thead tr'),body=table.querySelector('tbody');head.replaceChildren();body.replaceChildren();
      for(const c of columns){const th=el('th',c.label);th.dataset.columnKey=c.key;head.append(th);}
      for(const row of data.rows){const tr=el('tr');for(const c of columns)tr.append(el('td',format(row[c.key])));body.append(tr);}
      SamTable.attach(table,key());
      $('status').textContent=data.available?`${data.total.toLocaleString()} filtered entities.`:'Comparison unavailable: one or both captures were not validated as captured. See status and provenance above.';
      $('page').textContent=data.available?`Page ${page} of ${Math.max(1,Math.ceil(data.total/50))}`:'';
      $('prev').disabled=!data.available||page<=1;$('next').disabled=!data.available||page*50>=data.total;
      $('csv').disabled=!data.available||!data.total;$('pdf').disabled=!data.available||!data.total;
    } catch(e){if(ticket===revision&&e.name!=='AbortError'){$('status').textContent='Comparison failed. Refresh to retry.';error(e);}}
  }
  async function exportRows(kind) {
    if(!result?.available)return;
    const ticket=revision,q=params(),context=$('provenance').textContent+' '+$('scope').textContent+' '+$('warnings').textContent;
    exportController?.abort();exportController=new AbortController();const signal=exportController.signal;
    $('csv').disabled=true;$('pdf').disabled=true;
    try {
      const rows=[];let total=0;
      for(let p=1;p===1||rows.length<total;p++){
        const data=await api('compare',{...q,page:p,page_size:200},signal);
        if(ticket!==revision)return;
        if(!data.available||!data.rows.length&&rows.length<data.total)throw Error('Export is incomplete. Refresh and retry.');
        total=data.total;rows.push(...data.rows);$('export-status').textContent=`Preparing ${rows.length} of ${total} rows…`;
      }
      if(kind==='pdf')await SamTable.printReport({title:'M365 snapshot comparison',context,headings:columns.map(c=>c.label),rows:rows.map(r=>columns.map(c=>r[c.key]))});
      else {
        // Escape formula-leading text as well as CSV quotes.
        const cell=v=>'"'+String(typeof v==='string'&&/^[\s]*[=+@\-\t\r]/.test(v)?"'"+v:v??'').replaceAll('"','""')+'"';
        const csv=[['M365 snapshot comparison',context],columns.map(c=>c.label),...rows.map(r=>columns.map(c=>r[c.key]))].map(r=>r.map(cell).join(',')).join('\r\n');
        const url=URL.createObjectURL(new Blob(['\uFEFF'+csv],{type:'text/csv;charset=utf-8'})),a=el('a');a.href=url;a.download='m365-snapshot-comparison.csv';a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
      }
      $('export-status').textContent=`Exported ${rows.length} filtered rows.`;
    } catch(e){if(ticket===revision&&e.name!=='AbortError')$('export-status').textContent=e.message;}
    finally{if(ticket===revision){$('csv').disabled=false;$('pdf').disabled=false;}}
  }
  async function storage() {
    try{
      const data=await api('storage');$('storage').replaceChildren();
      for(const report of data.reports){const tr=el('tr');tr.append(el('td',report.label),el('td',bytes(report.initial_all_periods_bytes)),el('td',bytes(report.daily_payload_bytes)),el('td',bytes(report.retained_d7_payload_bytes)),el('td',bytes(report.annual_payload_bytes)));$('storage').append(tr);}
      $('storage-status').textContent='Up to 81 complete D7 jobs (567 report snapshots), plus 21 initial longer-period snapshots. 365-day collection volume shows throughput, not retained size. MB uses 1,000,000 bytes.';$('storage-scope').textContent=data.scope;
    }catch(e){$('storage-status').textContent=`Storage measurements unavailable: ${e.message}`;}
  }
  function reportChanged(){const r=catalog.reports.find(r=>r.id===$('report').value);$('metric').replaceChildren();for(const m of r.metrics)$('metric').add(new Option(`${m.id} (${m.unit})`,m.id));return captures();}
  $('report').onchange=reportChanged;$('period').onchange=()=>captures();$('more').onclick=()=>captures(true);
  $('refresh').onclick=()=>{storage();return captures();};
  for(const id of ['baseline','current','metric'])$(id).onchange=()=>{page=1;return compare();};
  $('prev').onclick=()=>{page--;return compare();};$('next').onclick=()=>{page++;return compare();};
  $('csv').onclick=()=>exportRows('csv');$('pdf').onclick=()=>exportRows('pdf');
  api('catalog').then(data=>{catalog=data;for(const r of data.reports)$('report').add(new Option(r.label,r.id));return reportChanged();}).catch(e=>{$('status').textContent='Report catalog unavailable.';error(e);});
  storage();
})();
