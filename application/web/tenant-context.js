"use strict";
// Keep a small client-side queue even when the server cannot record a failed request.
(() => {
  if(typeof window.addEventListener!=='function')return;
  const slow=5000,workspace=new URL(location.href).searchParams.get('workspace')||'DSUS';
  let user='',rows=[],counter=0;
  const storage=()=>`sam-performance:${workspace}:${user}`;
  const clean=()=>{rows=rows.filter(r=>Date.now()-new Date(r.occurred_at).getTime()<86400000).slice(-50);};
  const notify=()=>{clean();if(user){try{localStorage.setItem(storage(),JSON.stringify(rows));}catch(_){}}window.dispatchEvent(new CustomEvent('sam-performance-changed'));};
  function add(record){const old=rows.findIndex(r=>r.id===record.id);if(old>=0)rows.splice(old,1);rows.push(record);notify();}
  const label=()=>document.title?.split(' · ')[0]||'Page';
  function monitor(input,init,send){
    const url=new URL(input instanceof Request?input.url:input,location.href);
    if(url.origin!==location.origin||!/^\/(?:service\/)?api\//.test(url.pathname)||/\/notifications\/|\/api\/(session|tenants)$/.test(url.pathname))return send();
    const id=`local-${Date.now()}-${++counter}`,start=Date.now(),title=url.pathname.startsWith('/api/database')?'Database refresh':`${label()} data load`;
    const record=(kind,requestId=id)=>({id:requestId,title,kind,occurred_at:new Date().toISOString(),duration_ms:Date.now()-start,local:true});
    const timer=setTimeout(()=>add(record('Slow request')),slow);
    return send().then(response=>{const duration=Date.now()-start,requestId=response.headers?.get('x-request-id');if(requestId){rows=rows.filter(r=>r.id!==id);notify();}if(response.status>=500||duration>=slow)add({...record(response.status>=500?'Request failed':'Slow request',requestId||id),status:response.status});return response;},error=>{if(error.name!=='AbortError')add(record(error.name==='TimeoutError'?'Request timed out':'Request failed'));else if(Date.now()-start>=slow)add(record('Slow request'));throw error;}).finally(()=>clearTimeout(timer));
  }
  window.SamPerformance={monitor,records:()=>{clean();return [...rows].reverse();},setUser:name=>{const pending=user?[]:rows;user=String(name).toLowerCase();try{rows=JSON.parse(localStorage.getItem(storage())||'[]');if(!Array.isArray(rows))rows=[];}catch(_){rows=[];}for(const row of pending)if(!rows.some(r=>r.id===row.id))rows.push(row);notify();},dismiss:id=>{rows=rows.filter(r=>r.id!==id);notify();}};
  window.addEventListener('load',()=>{const nav=window.performance?.getEntriesByType('navigation')?.[0];if(nav&&nav.domContentLoadedEventEnd>=slow)add({id:`navigation-${Math.round(nav.startTime)}-${Date.now()}`,title:`${label()} page load`,kind:'Slow page load',duration_ms:Math.round(nav.domContentLoadedEventEnd),occurred_at:new Date().toISOString(),local:true});});
  if(typeof PerformanceObserver!=='undefined'){
    const observe=(type,check)=>{try{new PerformanceObserver(list=>list.getEntries().forEach(check)).observe({type,buffered:true});}catch(_){}};
    observe('resource',entry=>{if(entry.initiatorType!=='fetch'||entry.duration<slow)return;const url=new URL(entry.name,location.href);if(url.origin!==location.origin||!/^\/(?:service\/)?api\//.test(url.pathname)||url.pathname.includes('/notifications/'))return;if(rows.some(r=>Date.now()-new Date(r.occurred_at)<1500))return;add({id:`resource-${Math.round(entry.startTime)}`,title:`${label()} data load`,kind:'Slow response transfer',duration_ms:Math.round(entry.duration),occurred_at:new Date().toISOString(),local:true});});
    observe('longtask',entry=>{if(entry.duration>=slow&&entry.startTime<60000)add({id:`render-${Math.round(entry.startTime)}`,title:`${label()} page load`,kind:'Slow page rendering',duration_ms:Math.round(entry.duration),occurred_at:new Date().toISOString(),local:true});});
  }
})();
// Shared request status for every application API consumer, including modal reads.
(() => {
  if(typeof document.createElement!=='function'||typeof window.setInterval!=='function')return;
  const icons={portfolio:'M3 3h7v7H3ZM14 3h7v7h-7ZM3 14h7v7H3ZM14 14h7v7h-7Z',entra:'M12 2 2 12l10 10 10-10Z M2 12h20',endpoints:'M3 3h18v13H3ZM12 16v5M7 21h10',insights:'M3 3v18h18M7 17v-5M12 17V8M17 17V4',security:'m12 2 9 4v6c0 5-9 10-9 10S3 17 3 12V6Z M8 12l3 3 5-6',database:'M3 5c0-4 18-4 18 0s-18 4-18 0v14c0 4 18 4 18 0V5M3 12c0 4 18 4 18 0',integration:'M3 7h12l-4-4M21 17H9l4 4M15 7l-4 4M9 17l4-4',collector:'M12 3v12m-5-5 5 5 5-5M3 17v4h18v-4',access:'M5 10h14v11H5ZM8 10V6a4 4 0 0 1 8 0v4'};
  const contracts=[[/\/notifications(?:\/|$)/,'access','Notifications'],[/^\/api\/insights\/dashboard\/endpoints/,'endpoints','Endpoint dashboard'],[/^\/api\/insights\/dashboard\/shadow-ai/,'security','Shadow AI dashboard'],[/^\/api\/insights\/dashboard\/executive/,'portfolio','Executive dashboard'],[/^\/api\/insights\/dashboard\/migration/,'integration','Migration dashboard'],[/^\/api\/insights\/dashboard\/domains/,'insights','Domain activity dashboard'],[/^\/api\/database\/tables\//,'database','Table schema'],[/^\/api\/(?:profile|objects)/,'entra','Platform record'],[/^\/api\/it\/activity/,'entra','User activity'],[/^\/api\/it/,'entra','Entra applications'],[/^\/api\/endpoints/,'endpoints','Endpoint inventory'],[/^\/api\/shadow/,'security','Shadow AI'],[/^\/api\/(?:insights|sources|reports)/,'insights','Insights'],[/^\/api\/database/,'database','Database health'],[/^\/api\/(?:integration|tenants)/,'integration','Integration'],[/^\/api\/ad/,'entra','Classic AD'],[/^\/(?:service\/)?api\/(?:delta|collection|collector|jira|dependencies)/,'collector','Collection'],[/^\/api\/(?:permissions|access|mcp|admin)/,'access','Administration']];
  const make=(tag,cls,text)=>{const e=document.createElement(tag);if(cls)e.className=cls;if(text)e.textContent=text;return e;};
  let sequence=0;
  function monitor(input,init,send){
    const url=new URL(input instanceof Request?input.url:input,location.href),method=(init.method||(input instanceof Request?input.method:'GET')).toUpperCase();
    if(url.origin!==location.origin||!/^\/(?:service\/)?api\//.test(url.pathname)||url.pathname==='/api/session'||(!init.samForeground&&/\/notifications(?:\/|$)|\/api\/tenants$/.test(url.pathname))||init.samBackground)return send(init);
    const dialogs=[...document.querySelectorAll('dialog[open], [role="dialog"]:not([hidden]):not(dialog)')].filter(e=>e.getClientRects().length),dialog=dialogs.at(-1),host=dialog||document.querySelector('main')||document.body;
    // Explicit record progress owns these requests; do not show a second frame.
    if(host?.querySelector('.api-loading-frame:not([data-request-status])'))return send(init);
    const contract=contracts.find(([pattern])=>pattern.test(url.pathname)),module=contract?.[1]||'portfolio',label=contract?.[2]||'Portfolio';
    const frame=make('div','api-loading-frame api-request-status'),image=make('span','api-loading-icon'),body=make('div','api-loading-body'),title=make('strong',null,`${method==='GET'?'Loading':'Processing'} ${label}`),name=make('div','api-loading-contract'),stage=make('div','api-loading-stage','Waiting for response'),elapsed=make('span','api-loading-elapsed'),bar=make('div','api-loading-bar');
    frame.dataset.requestStatus=String(++sequence);frame.setAttribute('role','status');elapsed.setAttribute('aria-hidden','true');bar.setAttribute('aria-hidden','true');bar.append(make('span'));
    image.innerHTML=`<svg viewBox="0 0 24 24" aria-hidden="true"><path d="${icons[module]}"/></svg>`;
    // Never echo query values, user identifiers or arbitrary server strings.
    const routeWords=new Set('api service bootstrap objects people profile it activity assets findings audit portfolio approvals permissions mcp settings sources row rows endpoints records software devices evidence insights dashboard executive shadow-ai migration domains query reports report.csv config contracts definition access admin integration tenants groups users jira dependencies collection collector delta changes plan jobs notifications performance tables schema catalog preview lookup selections relationships refresh'.split(' '));
    name.textContent=`${label} · ${method} ${url.pathname.split('/').map(part=>routeWords.has(part)?part:part?':id':'').join('/')}`;
    body.append(title,name,stage,elapsed,bar);frame.append(image,body);
    const mount=dialog?.querySelector(':scope > .dialog-content, :scope > .endpoint-dialog-body, :scope > .detail-dialog-body, :scope > #database-schema-body')||host;
    let done=false,dock,bodyRead=false,finishTimer;const start=Date.now(),abort=new AbortController(),originalSignal=init.signal||(input instanceof Request?input.signal:undefined);
    const relay=()=>abort.abort(originalSignal.reason);if(originalSignal?.aborted)relay();else originalSignal?.addEventListener('abort',relay,{once:true});
    const close=()=>{if(method==='GET')abort.abort();finish();};dialog?.addEventListener('close',close,{once:true});
    const tick=()=>{elapsed.textContent=`${Math.floor((Date.now()-start)/1000)} s elapsed`;};
    const show=window.setTimeout(()=>{if(done||!mount?.isConnected)return;dock=mount.querySelector(':scope > .api-loading-dock');if(!dock){dock=make('div','api-loading-dock');mount.prepend(dock);}dock.append(frame);tick();},150);
    const timer=window.setInterval(tick,1000);
    function finish(){if(done)return;done=true;window.clearTimeout(show);window.clearTimeout(finishTimer);window.clearInterval(timer);originalSignal?.removeEventListener('abort',relay);dialog?.removeEventListener('close',close);frame.remove();if(dock&&!dock.children.length)dock.remove();}
    return Promise.resolve().then(()=>send({...init,signal:abort.signal})).then(response=>{
      stage.textContent='Reading response';finishTimer=window.setTimeout(()=>{if(!bodyRead)finish();},0);
      const getReader=response.body?.getReader?.bind(response.body);if(getReader)response.body.getReader=(...args)=>{bodyRead=true;window.clearTimeout(finishTimer);const reader=getReader(...args),read=reader.read.bind(reader),cancel=reader.cancel.bind(reader),release=reader.releaseLock.bind(reader);reader.read=async(...values)=>{try{const part=await read(...values);if(part.done){stage.textContent='Rendering view';finishTimer=window.setTimeout(finish,0);}return part;}catch(error){finish();throw error;}};reader.cancel=(...values)=>{finish();return cancel(...values);};reader.releaseLock=()=>{finish();return release();};return reader;};
      for(const kind of ['json','text','blob','arrayBuffer','formData']){const read=response[kind]?.bind(response);if(read)response[kind]=async(...args)=>{bodyRead=true;window.clearTimeout(finishTimer);try{return await read(...args);}finally{stage.textContent='Rendering view';finishTimer=window.setTimeout(finish,0);}};}
      return response;
    },error=>{finish();throw error;});
  }
  window.SamRequestStatus={monitor};
})();
// The tenant belongs to this page, not a shared cookie/localStorage session.
// Switching performs a full navigation; concurrent tabs retain their own context.
(() => {
  const tenant = new URL(location.href).searchParams.get('workspace') || 'DSUS';
  window.samTenant = tenant;
  let dirty=false,pendingWrites=0;
  document.addEventListener('input',event=>{if(event.target.closest('form') && event.target.type!=='search')dirty=true;});
  window.samConfirmTenantSwitch=()=>{
    if(pendingWrites){alert('Wait for the current save to finish before switching tenants.');return false;}
    return !dirty || confirm('Leave this workspace? Unsaved form changes will be lost.');
  };
  const originalFetch = window.fetch.bind(window);
  // Detail popups can inspect an explicitly selected workspace without switching this page.
  // Keep this escape hatch GET-only and fixed to the authorized object-detail API.
  window.samReadObject = (query, workspace, signal) => {const input='/api/objects?'+new URLSearchParams(query),init={credentials:'same-origin',headers:{Accept:'application/json','x-sam-tenant':workspace||tenant},signal};const send=options=>originalFetch(input,options);return window.SamRequestStatus?window.SamRequestStatus.monitor(input,init,send):send(init);};
  window.fetch = (input, init = {}) => {
    const url = new URL(input instanceof Request ? input.url : input, location.href);
    if (url.origin === location.origin && (url.pathname.startsWith('/api/') || url.pathname.startsWith('/service/api/'))) {
      const headers = new Headers(input instanceof Request ? input.headers : undefined);
      new Headers(init.headers).forEach((v,k) => headers.set(k,v));
      headers.set('x-sam-tenant', tenant);
      const method=(init.method || (input instanceof Request?input.method:'GET')).toUpperCase();
      const writing=!['GET','HEAD'].includes(method);
      if(writing)pendingWrites++;
      const send=()=>{const options={...init,headers},request=next=>originalFetch(input,next);return window.SamRequestStatus?window.SamRequestStatus.monitor(input,options,request):request(options);};
      return (window.SamPerformance?window.SamPerformance.monitor(input,init,send):send()).then(response=>{
        if(response.ok && writing && /^\/api\/(assets|findings)(\/|$)/.test(url.pathname))dirty=false;
        return response;
      }).finally(()=>{if(writing)pendingWrites--;});
    }
    return originalFetch(input, init);
  };
  const scope = root => {
    if (tenant === 'DSUS') return;
    const links = [...(root.matches?.('a[href]') ? [root] : []), ...root.querySelectorAll('a[href]')];
    for (const a of links) {
      if (a.dataset.tenantSwitch || a.getAttribute('href').startsWith('#')) continue;
      const url = new URL(a.href,location.href);
      if (url.origin === location.origin && !url.pathname.startsWith('/service/assets/')) {url.searchParams.set('workspace',tenant);a.href=url.href;}
    }
  };
  document.addEventListener('DOMContentLoaded', () => {
    scope(document);
    new MutationObserver(records => records.forEach(r => r.addedNodes.forEach(n => {if(n.nodeType===1)scope(n);}))).observe(document.body,{childList:true,subtree:true});
  });
})();
