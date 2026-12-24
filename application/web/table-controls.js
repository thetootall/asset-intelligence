"use strict";
(() => {
  const views = new Map();
  const valueOf = value => value?.tagName ? value.textContent : value;
  const empty = value => value === null || value === undefined || String(value).trim() === '';
  const number = value => !empty(value) && typeof value !== 'boolean' && /^[+-]?(?:\d+\.?\d*|\.\d+)$/.test(String(value).trim()) ? Number(value) : null;
  const boolean = value => typeof value === 'boolean' ? value : /^true$/i.test(String(value)) ? true : /^false$/i.test(String(value)) ? false : null;
  function infer(values) {
    const known = values.map(valueOf).filter(v => !empty(v));
    if (known.length && known.every(v => boolean(v) !== null)) return 'boolean';
    if (known.length && known.every(v => number(v) !== null && Number.isFinite(number(v)))) return 'number';
    return 'text';
  }
  function matches(value, filter) {
    value = valueOf(value);
    if (filter.op === 'empty') return empty(value);
    if (filter.op === 'notempty') return !empty(value);
    if (empty(value)) return false;
    if (filter.type === 'number') {
      const a = number(value), b = number(filter.value);
      if (a === null || b === null) return false;
      return ({eq:a===b,gt:a>b,lt:a<b,ge:a>=b,le:a<=b})[filter.op] === true;
    }
    if (filter.type === 'boolean') return boolean(value) !== null && boolean(value) === boolean(filter.value);
    const a = String(value).toLocaleLowerCase(), b = String(filter.value).toLocaleLowerCase();
    return filter.op === 'eq' ? a === b : filter.op === 'starts' ? a.startsWith(b) : a.includes(b);
  }
  function apply(rows, columns, query) {
    const byKey = new Map(columns.map(c => [c.key,c]));
    const filtered = rows.filter(row => (query.filters || []).every(f => byKey.has(f.column) && (f.op==='firstparty' ? byKey.get(f.column).firstParty?.(row)===true : matches(byKey.get(f.column).get(row), f))));
    const column = byKey.get(query.sort);
    if (!column) return filtered;
    return filtered.map((row,index)=>({row,index})).sort((a,b)=>{
      let x=valueOf(column.get(a.row)), y=valueOf(column.get(b.row));
      if (column.type==='number') { x=number(x); y=number(y); }
      if (column.type==='boolean') { x=boolean(x); y=boolean(y); }
      if(empty(x)||empty(y)) return empty(x)===empty(y)?a.index-b.index:empty(x)?1:-1;
      const order=column.type==='number'||column.type==='boolean' ? Number(x)-Number(y) : String(x).localeCompare(String(y),undefined,{numeric:true,sensitivity:'base'});
      return order*(query.direction==='desc'?-1:1)||a.index-b.index;
    }).map(item=>item.row);
  }
  function configure(key,columns,rows,onChange,remote=false) {
    const prior=views.get(key)||{filters:[],sort:'',direction:'asc'};
    prior.columns=columns.map((column,index)=>typeof column==='string'?{key:column,label:column,get:row=>row[index]}:{...column});
    for(const column of prior.columns)column.type ||= rows.some(r=>!empty(valueOf(column.get(r)))) ? infer(rows.map(column.get)) : prior.types?.[column.key] || 'text';
    prior.types=Object.fromEntries(prior.columns.map(c=>[c.key,c.type]));
    if(!prior.visible){try{const saved=JSON.parse(localStorage.getItem(`sam:table-columns:${window.samTenant||'DSUS'}:${window.location?.pathname||'page'}:${key}`)||'null');if(Array.isArray(saved))prior.visible=saved;}catch{}}
    if(prior.visible){prior.visible=prior.visible.filter(k=>prior.columns.some(c=>c.key===k));if(!prior.visible.length)delete prior.visible;}
    prior.filters=prior.filters.filter(f=>prior.columns.some(c=>c.key===f.column));
    Object.assign(prior,{rows,onChange,remote});views.set(key,prior);
    return remote?rows:apply(rows,prior.columns,prior);
  }
  const el=(tag,text,cls)=>{const node=document.createElement(tag);if(text!==undefined)node.textContent=text;if(cls)node.className=cls;return node;};
  function parseCsv(raw){
    const rows=[];let row=[],cell='',quoted=false;
    const input=String(raw).replace(/^\uFEFF/,'');
    for(let i=0;i<input.length;i++){
      const c=input[i];
      if(c==='"'){if(quoted&&input[i+1]==='"'){cell+='"';i++;}else quoted=!quoted;}
      else if(c===','&&!quoted){row.push(cell);cell='';}
      else if((c==='\n'||c==='\r')&&!quoted){if(c==='\r'&&input[i+1]==='\n')i++;row.push(cell);rows.push(row);row=[];cell='';}
      else cell+=c;
    }
    if(quoted)throw new Error('The report export ended inside a quoted field. Retry the export.');
    if(cell.length||row.length){row.push(cell);rows.push(row);}
    if(!rows.length)return [[]];
    if(rows.some(r=>r.length!==rows[0].length))throw new Error('The report export contains an incomplete row. Retry the export.');
    return rows;
  }
  function reportFilename(entity,report,extension='csv') {
    const clean=value=>String(value||'report').replace(/[^a-z0-9-]+/gi,'-').replace(/^-+|-+$/g,'').slice(0,100)||'report';
    return `${clean(entity)}-${clean(report)}-${new Date().toISOString().replace(/[-:.]/g,'')}.${extension}`;
  }
  function columnPicker(schema,selected,onApply) {
    const host=el('div',undefined,'report-column-tools'),toggle=el('button',undefined,'button button-quiet report-icon table-column-toggle'),panel=el('div',undefined,'table-filter-popup');
    toggle.type='button';toggle.title='Columns';toggle.setAttribute('aria-label','Columns');toggle.innerHTML='<span class="columns-icon" aria-hidden="true"></span>';toggle.setAttribute('aria-expanded','false');panel.hidden=true;panel.setAttribute('role','dialog');panel.setAttribute('aria-label','Choose report columns');
    const choices=[],message=el('p',undefined,'small-label');message.setAttribute('role','status');
    for(const c of schema){const label=el('label'),box=el('input');box.type='checkbox';box.checked=selected.includes(c.key);box.value=c.key;label.append(box,el('span',c.label));panel.append(label);choices.push(box);}
    const apply=el('button','Apply columns','button button-primary'),close=el('button','Cancel','button button-quiet');apply.type=close.type='button';
    close.onclick=()=>{panel.hidden=true;toggle.setAttribute('aria-expanded','false');toggle.focus();};
    apply.onclick=()=>{const keys=choices.filter(c=>c.checked).map(c=>c.value);if(!keys.length){message.textContent='Select at least one column.';return;}close.onclick();onApply(keys);};
    toggle.onclick=()=>{panel.hidden=!panel.hidden;toggle.setAttribute('aria-expanded',String(!panel.hidden));if(!panel.hidden)choices[0]?.focus();};
    panel.onkeydown=e=>{if(e.key==='Escape'){e.stopPropagation();close.onclick();}};panel.append(message,apply,close);host.append(toggle,panel);return host;
  }
  function printReport({title='Filtered report',context='',headings,rows,filename}){
    const frame=el('iframe');frame.className='sam-report-frame';frame.title='Print filtered report';frame.setAttribute('aria-hidden','true');document.body.append(frame);
    const report=frame.contentDocument,make=(tag,value)=>{const n=report.createElement(tag);if(value!==undefined)n.textContent=String(valueOf(value)??'');return n;};
    const stylesheet=make('link');stylesheet.rel='stylesheet';stylesheet.href='/service/assets/report.css';
    report.title=(filename||reportFilename(window.samTenant||'DSUS',title,'pdf')).replace(/\.pdf$/i,'');report.body.append(make('h1',title),make('p',context));
    const table=make('table'),head=make('thead'),line=make('tr'),body=make('tbody');headings.forEach(h=>line.append(make('th',h)));head.append(line);
    rows.forEach(values=>{const tr=make('tr');values.forEach(v=>tr.append(make('td',v)));body.append(tr);});table.append(head,body);report.body.append(table);
    frame.contentWindow.addEventListener('afterprint',()=>frame.remove(),{once:true});
    // Print an isolated document: open dialogs, hidden tabs and screen pagination cannot hide rows.
    return new Promise((resolve,reject)=>{
      stylesheet.onload=()=>{frame.contentWindow.focus();frame.contentWindow.print();resolve();};
      stylesheet.onerror=()=>{frame.remove();reject(new Error('Unable to load report formatting. Retry export.'));};
      report.head.append(stylesheet);
    });
  }
  function reportAction(button,kind) {
    const label=kind==='csv'?'Export CSV':'Report to PDF';
    button.title=label;button.setAttribute('aria-label',label);button.className+=' report-icon';
    const detail=kind==='csv'?'<path d="M8 11h8v7H8Z M8 14h8 M12 11v7"/>':'<text x="6" y="17" font-size="6" fill="currentColor" stroke="none">PDF</text>';
    button.innerHTML='<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M14 2H5v20h14V7Z M14 2v5h5"/>'+detail+'</svg>';
  }
  function toolbar(key) {
    const state=views.get(key),bar=el('div',undefined,'table-tools');
    const toggle=el('button',undefined,'button button-quiet report-icon table-filter-toggle');toggle.type='button';toggle.title='Filter';toggle.setAttribute('aria-label','Filter by column');toggle.setAttribute('aria-expanded','false');
    toggle.innerHTML='<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 4h18l-7 8v7l-4 2v-9Z"/></svg>';
    const popup=el('div',undefined,'table-filter-popup');popup.hidden=true;popup.setAttribute('role','dialog');popup.setAttribute('aria-label','Filter by column');
    if(typeof popup.showPopover==='function'){
      popup.setAttribute('popover','auto');
      popup.addEventListener('toggle',event=>{if(event.newState==='closed'){popup.hidden=true;toggle.setAttribute('aria-expanded','false');}});
    }
    const column=el('select'),operator=el('select'),input=el('input'),bool=el('select'),error=el('p',undefined,'table-filter-error');
    column.setAttribute('aria-label','Column');operator.setAttribute('aria-label','Comparison');input.setAttribute('aria-label','Filter value');bool.setAttribute('aria-label','Boolean value');error.setAttribute('role','status');
    for(const c of state.columns.filter(c=>c.filterable!==false))column.add(new Option(c.label,c.key));
    bool.add(new Option('TRUE','true'));bool.add(new Option('FALSE','false'));
    const firstParty=el('input');firstParty.type='checkbox';firstParty.setAttribute('aria-label','Show only Microsoft first-party apps');
    const publisherOption=el('label',undefined,'publisher-filter-option');publisherOption.append(firstParty,el('span','Show only Microsoft first-party apps'));publisherOption.hidden=true;
    function types(){const c=state.columns.find(c=>c.key===column.value);operator.replaceChildren();const options=c?.type==='number'?[['eq','Equals'],['gt','Greater than'],['lt','Less than'],['ge','Greater than or equal'],['le','Less than or equal']]:c?.type==='boolean'?[['eq','Equals']]:[['contains','Contains'],['eq','Equals'],['starts','Starts with']];for(const [v,label] of [...options,['empty','Is empty'],['notempty','Is not empty']])operator.add(new Option(label,v));input.type=c?.type==='number'?'number':'text';input.step='any';input.value='';firstParty.checked=!!c?.firstParty&&state.filters.some(f=>f.column===c.key&&f.op==='firstparty');publisherOption.hidden=!c?.firstParty;valueControl();}
    function valueControl(){const noValue=['empty','notempty'].includes(operator.value),isBool=state.columns.find(c=>c.key===column.value)?.type==='boolean';input.hidden=noValue||isBool;bool.hidden=noValue||!isBool;input.disabled=!publisherOption.hidden&&firstParty.checked;operator.disabled=input.disabled;if(input.disabled)input.value='';}
    firstParty.onchange=valueControl;
    column.onchange=types;operator.onchange=valueControl;
    const add=el('button','Apply filter','button button-primary');add.type='button';
    add.onclick=()=>{const c=state.columns.find(c=>c.key===column.value),value=c?.type==='boolean'?bool.value:input.value;if(!c)return;if(c.firstParty&&firstParty.checked){if(state.filters.filter(f=>f.column!==c.key).length>=12){error.textContent='Use up to 12 filters.';return;}state.filters=state.filters.filter(f=>f.column!==c.key);state.filters.push({column:c.key,type:'text',op:'firstparty',value:''});state.onChange();return;}if(!['empty','notempty'].includes(operator.value)&&(empty(value)||c.type==='number'&&(number(value)===null||!Number.isFinite(number(value))))){error.textContent='Enter a valid filter value.';return;}if(state.filters.length>=12){error.textContent='Use up to 12 filters.';return;}if(c.firstParty)state.filters=state.filters.filter(f=>f.column!==c.key);state.filters.push({column:c.key,type:c.type,op:operator.value,value});state.onChange();};
    const close=el('button','Close','button button-quiet');close.type='button';close.onclick=()=>{popup.hidePopover?.();popup.hidden=true;toggle.setAttribute('aria-expanded','false');toggle.focus();};
    popup.append(el('strong','Filter by'),column,operator,input,bool);if(state.columns.some(c=>c.firstParty))popup.append(publisherOption);popup.append(error,add,close);bar.append(toggle,popup);
    toggle.onclick=()=>{
      if(!popup.hidden){close.onclick();return;}
      popup.hidden=false;toggle.setAttribute('aria-expanded','true');
      if(popup.showPopover){popup.showPopover();const box=toggle.getBoundingClientRect();popup.style.left=Math.max(12,Math.min(box.left,window.innerWidth-popup.offsetWidth-12))+'px';popup.style.top=Math.max(12,Math.min(box.bottom+6,window.innerHeight-popup.offsetHeight-12))+'px';}
      column.focus();
    };
    popup.onkeydown=event=>{if(event.key==='Escape'){event.stopPropagation();close.onclick();}if(event.key==='Enter'&&event.target===input){event.preventDefault();add.onclick();}};
    types();
    state.filters.forEach((f,index)=>{const chip=el('button',`${state.columns.find(c=>c.key===f.column)?.label} ${f.op==='firstparty'?'Microsoft first-party only':f.op+' '+f.value} ×`,'table-filter-chip');chip.type='button';chip.setAttribute('aria-label',`Remove filter ${chip.textContent}`);chip.onclick=()=>{state.filters.splice(index,1);state.onChange();};bar.append(chip);});
    if(state.filters.length){const clear=el('button','Clear filters','text-button');clear.type='button';clear.onclick=()=>{state.filters=[];state.onChange();};bar.append(clear);}
    if(!state.remote&&!key.startsWith('integration:')){
      bar.append(columnPicker(state.columns.filter(c=>c.filterable!==false),state.visible||state.columns.map(c=>c.key),keys=>{state.visible=keys;try{localStorage.setItem(`sam:table-columns:${window.samTenant||'DSUS'}:${window.location?.pathname||'page'}:${key}`,JSON.stringify(keys));}catch{}state.onChange();}));
      const csv=el('button','Export CSV','button button-quiet');csv.type='button';csv.onclick=()=>{
        const columns=state.columns.filter(c=>c.filterable!==false&&(!state.visible||state.visible.includes(c.key))),rows=apply(state.rows,state.columns,state);
        const cell=value=>{let text=String(valueOf(value)??'');if(/^[\s]*[=+\-@\t\r]/.test(text))text="'"+text;return '"'+text.replaceAll('"','""')+'"';};
        const contents='\uFEFF'+[columns.map(c=>c.label),...rows.map(r=>columns.map(c=>c.get(r)))].map(row=>row.map(cell).join(',')).join('\r\n');
        const url=URL.createObjectURL(new Blob([contents],{type:'text/csv;charset=utf-8'})),link=el('a');link.href=url;link.download=reportFilename(window.samTenant||'DSUS',document.title||key,'csv');link.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
      };
      const reportError=el('p',undefined,'table-filter-error');reportError.setAttribute('role','status');
      const pdf=el('button','Report to PDF','button button-quiet');pdf.type='button';pdf.title='Save all filtered rows as PDF using the print dialog';pdf.onclick=async()=>{
        pdf.disabled=true;reportError.textContent='';
        const columns=state.columns.filter(c=>c.filterable!==false&&(!state.visible||state.visible.includes(c.key))),rows=apply(state.rows,state.columns,state);
        try{await printReport({title:document.title||'Filtered report',context:`${window.samTenant||'DSUS'} · ${rows.length} filtered records`,headings:columns.map(c=>c.label),rows:rows.map(r=>columns.map(c=>c.get(r)))});}catch(failure){reportError.textContent=failure.message;}finally{pdf.disabled=false;}
      };reportAction(csv,'csv');reportAction(pdf,'pdf');bar.append(csv,pdf,reportError);
    }
    return bar;
  }
  function attach(table,key) {
    const state=views.get(key);if(!state||!table)return;
    table.dataset.samTable=key;
    const host=table.closest('.table-scroll')||table.closest('.integration-table')||table;
    if(host.previousElementSibling?.classList.contains('table-tools'))host.previousElementSibling.remove();
    host.before(toolbar(key));
    [...table.querySelectorAll('thead tr:first-child th')].forEach((th,index)=>{
      const c=th.dataset.columnKey?state.columns.find(c=>c.key===th.dataset.columnKey):state.columns[index];if(!c||c.sortable===false)return;
      th.hidden=!!state.visible&&!state.visible.includes(c.key);
      th.replaceChildren();th.setAttribute('aria-sort',state.sort===c.key?(state.direction==='desc'?'descending':'ascending'):'none');
      const button=el('button',`${c.label} ${state.sort===c.key?(state.direction==='desc'?'↓':'↑'):'↕'}`,'sort-button');button.type='button';button.onclick=()=>{state.direction=state.sort===c.key&&state.direction==='asc'?'desc':'asc';state.sort=c.key;state.onChange();};th.append(button);
    });
    if(state.visible&&!state.remote){for(const row of table.querySelectorAll('tbody tr'))[...row.children].forEach((cell,index)=>{const c=state.columns[index];cell.hidden=!!c&&c.filterable!==false&&!state.visible.includes(c.key);});}
  }
  function publisherFilter(key){const state=views.get(key);return !!state?.filters.some(f=>state.columns.some(c=>c.key===f.column&&c.firstParty));}
  function clearPublisherFilter(key){const state=views.get(key);if(state)state.filters=state.filters.filter(f=>!state.columns.some(c=>c.key===f.column&&c.firstParty));}
  function publisherOnly(key){return !!views.get(key)?.filters.some(f=>f.op==='firstparty');}
  function clearPublisherOnly(key){const state=views.get(key);if(state)state.filters=state.filters.filter(f=>f.op!=='firstparty');}
  function microsoftFirstParty(app){return typeof app.microsoft_first_party==='boolean'?app.microsoft_first_party:app.AppOwnerOrganizationId==='f8cdef31-a31e-4b4a-93e4-5f571e91255a'||/microsoft/i.test(app.PublisherName||'');}
  function restore(key,query){const state=views.get(key);if(!state)return;state.filters=Array.isArray(query.filters)?query.filters.map(f=>({...f})):[];state.sort=String(query.sort||'');state.direction=query.direction==='desc'?'desc':'asc';}
  function query(key){const state=views.get(key);return state?{filters:state.filters,sort:state.sort,direction:state.direction}: {filters:[],sort:'',direction:'asc'};}
  // Complete secondary tables only. Paged grids register explicit full-data adapters.
  const autoTables=new WeakMap();
  function scan(){for(const table of document.querySelectorAll('table:not([data-table-manual])')){
    if(table.closest('#migration-print')||!table.tHead||!table.tBodies[0])continue;
    let saved=autoTables.get(table);if(table.dataset.samTable&&!saved)continue;
    const headers=[...table.tHead.rows[0].cells];if(headers.length<2)continue;
    const rows=[...table.tBodies[0].rows];
    if(saved&&rows.length===saved.shown.length&&rows.every((r,i)=>r===saved.shown[i])&&table.tBodies[0].textContent===saved.text)continue;
    if(!saved){saved={key:`auto-${views.size}`,columns:headers.map((th,i)=>({key:String(i),label:th.textContent.trim().replace(/[↕↑↓]/g,''),get:row=>row.cells[i]?.textContent||'',sortable:!!th.textContent.trim(),filterable:!!th.textContent.trim()}))};autoTables.set(table,saved);}
    const render=()=>{const result=configure(saved.key,saved.columns,rows,render);table.tBodies[0].replaceChildren(...result);saved.shown=result;saved.text=table.tBodies[0].textContent;attach(table,saved.key);};render();
  }}
  window.SamTable={configure,attach,query,restore,apply,infer,matches,toolbar,enhance:scan,printReport,parseCsv,reportAction,reportFilename,columnPicker,publisherFilter,clearPublisherFilter,publisherOnly,clearPublisherOnly,microsoftFirstParty};
  if(typeof MutationObserver!=='undefined'){
    let pending=false;const observer=new MutationObserver(()=>{if(!pending){pending=true;queueMicrotask(()=>{pending=false;scan();});}});
    document.addEventListener('DOMContentLoaded',()=>{observer.observe(document.body,{childList:true,subtree:true});scan();});
  }
})();
