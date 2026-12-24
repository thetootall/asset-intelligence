"use strict";
(() => {
  const el=(tag,text,cls)=>{const n=document.createElement(tag);if(text!=null)n.textContent=text;if(cls)n.className=cls;return n;};
  let infoCount=0;
  function info(text,label='More information'){
    const wrap=el('span',null,'sam-info'),button=el('button',null,'sam-info-button'),popup=el('div',null,'sam-info-popup'),close=el('button','×','sam-info-close');
    button.type=close.type='button';button.setAttribute('aria-label',label);button.setAttribute('aria-expanded','false');popup.id=`sam-info-${++infoCount}`;button.setAttribute('aria-controls',popup.id);popup.hidden=true;popup.setAttribute('role','dialog');popup.setAttribute('aria-label',label);popup.tabIndex=-1;
    button.innerHTML='<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M12 10v7M12 6v2"/></svg>';
    close.setAttribute('aria-label','Close information');popup.append(close,el('p',text));wrap.append(button,popup);
    const hide=()=>{if(popup.hidePopover&&popup.matches(':popover-open'))popup.hidePopover();popup.hidden=true;button.setAttribute('aria-expanded','false');};
    if(typeof popup.showPopover==='function'){popup.setAttribute('popover','auto');popup.addEventListener('toggle',e=>{if(e.newState==='closed'){popup.hidden=true;button.setAttribute('aria-expanded','false');}});}
    button.onclick=e=>{e.stopPropagation();if(!popup.hidden){hide();return;}popup.hidden=false;button.setAttribute('aria-expanded','true');if(popup.showPopover){popup.showPopover();const box=button.getBoundingClientRect();popup.style.left=Math.max(12,Math.min(box.left,innerWidth-popup.offsetWidth-12))+'px';popup.style.top=Math.max(12,Math.min(box.bottom+6,innerHeight-popup.offsetHeight-12))+'px';}popup.focus();};
    close.onclick=()=>{hide();button.focus();};popup.onkeydown=e=>{if(e.key==='Escape'){e.preventDefault();e.stopPropagation();hide();button.focus();}};return wrap;
  }
  window.SamHelp={info};
  const guidanceSelector='.page-description,.card-description,.section-hint,.access-help,.field-hint,.form-hint';
  function compactGuidance(node){
    if(!node.matches(guidanceSelector)||node.closest('[role="alert"],.error-notice,.sam-info-popup')||node.querySelector('.sam-info')||!node.textContent.trim())return;
    // Keep links and field description IDs; only general guidance opts into this UI.
    const content=Array.from(node.childNodes),control=info('','More information'),popup=control.querySelector('.sam-info-popup');
    popup.lastElementChild.replaceWith(...content);node.replaceChildren(control);node.classList.add('sam-info-host');
  }
  document.querySelectorAll(guidanceSelector).forEach(compactGuidance);
  new MutationObserver(changes=>{
    const candidates=new Set();
    for(const change of changes){const parent=change.target.nodeType===1?change.target:change.target.parentElement;const host=parent?.closest(guidanceSelector);if(host)candidates.add(host);for(const node of change.addedNodes){if(node.nodeType!==1)continue;if(node.matches(guidanceSelector))candidates.add(node);node.querySelectorAll(guidanceSelector).forEach(v=>candidates.add(v));}}
    candidates.forEach(compactGuidance);
  }).observe(document.body,{childList:true,characterData:true,subtree:true});

  const menuMarkup = "<nav class=\"navigation\" aria-label=\"Workspace\">\n      <a class=\"nav-item\" href=\"/?view=portfolio\"><svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><rect x=\"3\" y=\"3\" width=\"7\" height=\"7\" rx=\"1\"/><rect x=\"14\" y=\"3\" width=\"7\" height=\"7\" rx=\"1\"/><rect x=\"3\" y=\"14\" width=\"7\" height=\"7\" rx=\"1\"/><rect x=\"14\" y=\"14\" width=\"7\" height=\"7\" rx=\"1\"/></svg>Portfolio</a>\n      <a id=\"admin-link\" class=\"nav-item\" href=\"/service\" hidden><svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M4 7h16M4 17h16M8 4v6M16 14v6\"/></svg>Collection Service</a>\n      <a id=\"it-link\" class=\"nav-item\" href=\"/it\"><svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><rect x=\"3\" y=\"3\" width=\"18\" height=\"13\" rx=\"2\"/><path d=\"M8 21h8M12 16v5\"/></svg>Entra ID</a>\n      \n    <a class=\"nav-item\" href=\"/objects?type=activity\"><svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><circle cx=\"9\" cy=\"7\" r=\"3\"/><path d=\"M3 21v-3a6 6 0 0 1 12 0v3M17 4a3 3 0 0 1 0 6M19 14a5 5 0 0 1 3 4\"/></svg>User Activity</a><a class=\"nav-item\" id=\"access-link\" href=\"/administrator\" hidden><svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M12 3 3 7v5c0 5 9 9 9 9s9-4 9-9V7l-9-4ZM8 12l3 3 5-6\"/></svg>Administrator</a><a class=\"nav-item\" id=\"ad-link\" href=\"/ad\"><svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><rect x=\"8\" y=\"2\" width=\"8\" height=\"5\" rx=\"1\"/><path d=\"M12 7v5M4 12h16M4 12v4M12 12v4M20 12v4\"/><rect x=\"1\" y=\"16\" width=\"6\" height=\"5\" rx=\"1\"/><rect x=\"9\" y=\"16\" width=\"6\" height=\"5\" rx=\"1\"/><rect x=\"17\" y=\"16\" width=\"6\" height=\"5\" rx=\"1\"/></svg>Classic AD</a><a id=\"shadow-ai-link\" class=\"nav-item\" href=\"/shadow-ai\"><svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M12 3 3 7v5c0 5 9 9 9 9s9-4 9-9V7l-9-4ZM8 12l3 3 5-6\"/></svg>Shadow AI</a></nav>";
  const header=document.querySelector('.masthead'); if(!header)return;
  const currentNav=document.querySelector('.navigation');
  const menu=document.createElement('details');menu.className='app-menu';
  menu.innerHTML='<summary aria-label="Open application menu" aria-controls="application-navigation"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 6h16M4 12h16M4 18h16"/></svg></summary>'+menuMarkup;
  // Keep the existing portfolio controls and their badges; other pages use links.
  if(location.pathname==='/' || location.pathname.startsWith('/portfolio/')){
    const newNav=menu.querySelector('nav');newNav.replaceWith(currentNav);
    currentNav.querySelector('.nav-end')?.remove();
    const tabs=document.querySelector('#portfolio-tabs');
    if(tabs){
      currentNav.querySelectorAll('[data-view]').forEach(item=>{item.id='portfolio-'+item.dataset.view;item.className='portfolio-tab';item.setAttribute('role','tab');item.setAttribute('aria-controls','content');tabs.append(item);});
      const home=document.createElement('a');home.href='/?view=portfolio';home.className='nav-item active';home.setAttribute('aria-current','page');home.innerHTML='<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/></svg>Portfolio';currentNav.prepend(home);
    }
    const extra=document.createElement('div');extra.innerHTML=menuMarkup;
    currentNav.append(...[...extra.querySelectorAll('a')].filter(a=>a.id==='access-link'||a.id==='ad-link'||a.id==='shadow-ai-link'||a.href.includes('/objects')));
  }else currentNav?.remove();
  const nav=menu.querySelector('nav');nav.id='application-navigation';nav.setAttribute('aria-label','Application navigation');header.prepend(menu);
  // Move existing nodes so portfolio handlers, icons and the review badge survive.
  const order=['portfolio','/endpoints','/shadow-ai','/insights','/integration','/it','/ad','/objects','/service','/administrator'];
  const navKey=item=>item.dataset.view||((url)=>url.pathname==='/'?url.searchParams.get('view')||'portfolio':url.pathname.startsWith('/insights/')?'/insights':url.pathname)(new URL(item.href));
  const sortNavigation=()=>[...nav.querySelectorAll('.nav-item')].sort((a,b)=>order.indexOf(navKey(a))-order.indexOf(navKey(b))).forEach(item=>nav.append(item));
  sortNavigation();
  header.querySelector('.brand').innerHTML='<img src="/service/assets/ds-lockup-rev.svg" width="474" height="120" alt="Datasite">';
  const identity=header.querySelector('.identity');identity.id='identity';identity.textContent='Signed in: checking…';
  const title=header.querySelector('.product-name');
  const tenant=window.samTenant||'DSUS';
  const switcher=document.createElement('details');switcher.className='tenant-switcher';
  const brand=header.querySelector('.brand');const summary=document.createElement('summary');summary.setAttribute('aria-label','Switch tenant');summary.append(...brand.children);const badge=document.createElement('span');badge.textContent=tenant+' ▾';summary.append(badge);switcher.append(summary);brand.replaceWith(switcher);summary.className='brand';
  const choices=document.createElement('div');choices.className='tenant-choices';switcher.append(choices);
  fetch('/api/tenants').then(r=>{if(!r.ok)throw Error('Tenant list unavailable');return r.json();}).then(data=>{
    for(const t of [data.root,...data.tenants.filter(t=>t.status==='Ready')]){const a=document.createElement('a');a.dataset.tenantSwitch='true';a.href='/?workspace='+encodeURIComponent(t.code);a.textContent=t.name+' · '+t.code;if(t.code===tenant)a.setAttribute('aria-current','true');a.addEventListener('click',event=>{if(t.code!==tenant && window.samConfirmTenantSwitch && !window.samConfirmTenantSwitch())event.preventDefault();});choices.append(a);}

  }).catch(()=>{choices.textContent='Tenant list unavailable. Refresh to retry.';});
  document.addEventListener('click',e=>{if(!switcher.contains(e.target))switcher.open=false;});
  document.addEventListener('keydown',e=>{if(e.key==='Escape'&&switcher.open){switcher.open=false;summary.focus();}});
  const labels={portfolio:'Portfolio',approvals:'Approvals',reviews:'Reviews',renewals:'Renewals',quality:'Data Quality'};
  function section(name){title.textContent=`Asset Intelligence · ${name}${tenant==='DSUS'?'':' · '+tenant}`;document.title=`${name} · Asset Intelligence`;}
  const view=new URLSearchParams(location.search).get('view');
  const name=['/administrator','/tenants','/access','/service/access'].includes(location.pathname)?'Administrator':location.pathname.startsWith('/insights')?'Insights':location.pathname==='/integration'?'Tenant manager':location.pathname.startsWith('/service/sources')?'Source explorer':location.pathname.endsWith('/access')?'User Access':location.pathname.startsWith('/service')?'Collection Service':location.pathname==='/endpoints'?'Endpoints':location.pathname==='/ad'?'Classic AD':location.pathname==='/shadow-ai'?'Shadow AI':location.pathname==='/it'?'Entra ID':location.pathname==='/objects'?(new URLSearchParams(location.search).get('type')==='user'&&!new URLSearchParams(location.search).get('id')&&!new URLSearchParams(location.search).get('lookup')?'My profile':'User Activity'):'Portfolio';
  section(name);
  nav.querySelectorAll('a').forEach(a=>{const url=new URL(a.href);const active=url.pathname===location.pathname && (url.pathname!=='/' || true);a.classList.toggle('active',active);if(active)a.setAttribute('aria-current','page');});
  nav.addEventListener('click',event=>{const item=event.target.closest('.nav-item');if(!item)return;if(item.dataset.view){section(labels[item.dataset.view]);const url=new URL(location.href);url.searchParams.set('view',item.dataset.view);history.replaceState(null,'',url);}menu.open=false;menu.querySelector('summary').focus();});
  const button=document.querySelector('#theme-toggle');const host=button.parentElement;
  const picker=document.createElement('div');picker.className='theme-menu';picker.id='theme-menu';picker.hidden=true;picker.setAttribute('role','group');picker.setAttribute('aria-label','Choose appearance');
  picker.innerHTML='<button type="button" data-theme-mode="light"><svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 2v2m0 16v2M2 12h2m16 0h2M5 5l2 2m10 10 2 2M5 19l2-2m10-10 2-2"/></svg>Light</button><button type="button" data-theme-mode="dark"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M20.5 13A8.5 8.5 0 0 1 11 3.5 8.5 8.5 0 1 0 20.5 13Z"/></svg>Dark</button><button type="button" data-theme-mode="datasite"><img src="/service/assets/ds-lockup-rgb-blk.svg" alt="Datasite" width="470" height="120"></button>';
  host.append(picker);button.innerHTML='<img src="/service/assets/theme-icon.png" width="24" height="24" alt="">';button.setAttribute('aria-label','Choose appearance');button.title='Choose appearance';button.setAttribute('aria-expanded','false');button.setAttribute('aria-controls','theme-menu');
  function openPicker(open){picker.hidden=!open;button.setAttribute('aria-expanded',String(open));if(open)picker.querySelector('button').focus();}
  function apply(value){const mode=['light','dark','datasite'].includes(value)?value:'light';document.body.dataset.theme=mode;document.documentElement.dataset.theme=mode;picker.querySelectorAll('button').forEach(b=>b.setAttribute('aria-pressed',String(b.dataset.themeMode===mode)));try{localStorage.setItem('software-asset-manager-theme',mode);}catch(_){} }
  let saved='light';try{saved=localStorage.getItem('software-asset-manager-theme')||'light';}catch(_){}apply(saved);
  button.addEventListener('click',()=>openPicker(picker.hidden));
  picker.addEventListener('click',event=>{const option=event.target.closest('[data-theme-mode]');if(option){apply(option.dataset.themeMode);openPicker(false);button.focus();}});
  document.addEventListener('click',event=>{if(!menu.contains(event.target))menu.open=false;if(!host.contains(event.target))openPicker(false);});
  document.addEventListener('keydown',event=>{if(event.key==='Escape'){if(menu.open){menu.open=false;menu.querySelector('summary').focus();}if(!picker.hidden){openPicker(false);button.focus();}}});
  window.addEventListener('storage',event=>{if(event.key==='software-asset-manager-theme')apply(event.newValue);});
  // Navigation and API gates consume the same effective capabilities.
  function approvalAlerts(session){
    const approvalsAllowed=['portfolio.read','evidence.read'].every(p=>session.permissions?.includes(p));
    window.SamPerformance?.setUser(session.user.name);
    const wrap=el('div',null,'identity-alerts');identity.replaceWith(wrap);
    const alert=el('button',null,'approval-alert');alert.type='button';alert.title='Notifications';alert.setAttribute('aria-label','Notifications');
    alert.innerHTML='<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M18 8a6 6 0 0 0-12 0c0 7-3 7-3 9h18c0-2-3-2-3-9M10 21h4"/></svg>';
    const badge=el('span','…','approval-alert-count');badge.setAttribute('aria-live','polite');alert.append(badge);wrap.append(alert,identity);
    let data={records:[],total:0},performance=[],failed=false,performanceFailed=false,dialog=null;
    const storageKey=`sam-approval-alerts:${tenant}:${session.user.name.toLowerCase()}`,dismissKey=`sam-performance-dismissed:${tenant}:${session.user.name.toLowerCase()}`;
    let dismissed={};try{dismissed=JSON.parse(localStorage.getItem(dismissKey)||'{}');}catch(_){}if(!dismissed||typeof dismissed!=='object'||Array.isArray(dismissed))dismissed={};
    const fingerprint=rows=>JSON.stringify(rows.map(r=>[r.svr_key,r.assignment_version]));
    function issues(){const all=new Map();for(const r of [...(window.SamPerformance?.records()||[]),...performance]){const id=r.request_id||r.id;if(!dismissed[id])all.set(id,{...r,id});}return [...all.values()].slice(0,50);}
    function update(){const count=data.total+issues().length;badge.textContent=count?String(count):failed||performanceFailed?'!':'0';alert.setAttribute('aria-label',`Notifications: ${data.total} approvals, ${issues().length} performance alerts`);}
    function dismiss(id){dismissed[id]=Date.now();dismissed=Object.fromEntries(Object.entries(dismissed).filter(([,t])=>Date.now()-t<86400000).slice(-200));try{localStorage.setItem(dismissKey,JSON.stringify(dismissed));}catch(_){}window.SamPerformance?.dismiss(id);update();}
    function open(){
      if(dialog?.open)return;dialog=el('dialog',null,'detail-dialog approval-notifications');dialog.setAttribute('aria-label','Notifications');const content=el('div',null,'dialog-content');
      const heading=el('div',null,'notification-heading'),actions=el('div',null,'notification-actions'),close=el('button','×','icon-button'),retry=el('button',null,'icon-button');
      close.type='button';close.title='Close notifications';close.setAttribute('aria-label','Close notifications');close.onclick=()=>dialog.close();
      retry.type='button';retry.title='Refresh notifications';retry.setAttribute('aria-label','Refresh notifications');retry.innerHTML='<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M20 7v5h-5M4 17v-5h5M6.1 7a7 7 0 0 1 11.6-1L20 9M4 15l2.3 3A7 7 0 0 0 17.9 17"/></svg>';
      actions.append(retry,close);heading.append(el('h2','Notifications'),actions);dialog.append(heading);
      if(approvalsAllowed){content.append(el('h3',`${data.total} approvals awaiting your response`));if(failed)content.append(el('p','Approval notifications unavailable. Close and retry.'));const list=el('ul');for(const row of data.records.slice(0,20)){const item=el('li'),link=el('a',`${row.svr_key} · ${row.name||'Review alignment'}`);link.href=`/?${new URLSearchParams({view:'approvals',approval:row.svr_key,workspace:tenant})}`;item.append(link);list.append(item);}content.append(list);const all=el('a','Open Approvals','button button-quiet');all.href=`/?${new URLSearchParams({view:'approvals',workspace:tenant})}`;content.append(all);}
      content.append(el('h3','Performance alerts'));if(window.SamHelp)content.append(window.SamHelp.info('Latest 50 queued alerts within 24 hours. Dismissals apply to your browser and do not remove request history.','About performance alerts'));if(performanceFailed)content.append(el('p','Server alert queue unavailable. Local alerts are retained.','notice'));
      const list=el('ul',null,'performance-alert-list'),records=issues();if(!records.length)list.append(el('li','None'));for(const row of records){const item=el('li'),dismissButton=el('button','Dismiss','button button-quiet');dismissButton.type='button';item.append(el('strong',row.title),el('p',`${row.kind||(row.status>=500?'Request failed':'Slow request')} · ${(row.duration_ms/1000).toFixed(1)} s${row.status?' · HTTP '+row.status:''}`),el('p',new Date(row.occurred_at).toLocaleString(),'small-label'));if(row.request_id)item.append(el('p','Request '+row.request_id,'small-label'));dismissButton.onclick=()=>{dismiss(row.id);item.remove();};item.append(dismissButton);list.append(item);}content.append(list);
      retry.onclick=async()=>{const current=dialog;retry.disabled=true;retry.setAttribute('aria-busy','true');await Promise.all([load(false,true),loadPerformance(true)]);if(dialog!==current||!current.open)return;current.close();current.remove();dialog=null;open();dialog.querySelector('[aria-label="Refresh notifications"]').focus();};dialog.append(content);document.body.append(dialog);const instance=dialog;instance.addEventListener('close',()=>{instance.remove();if(dialog===instance){dialog=null;alert.focus();}});dialog.showModal();try{sessionStorage.setItem(storageKey,fingerprint(data.records));}catch(_){}
    }
    async function load(popup,foreground=false){if(!approvalsAllowed)return;try{const r=await fetch('/api/portfolio/approvals/notifications',{credentials:'same-origin',cache:'no-store',samForeground:foreground});if(!r.ok)throw Error();const result=await r.json();if(!Array.isArray(result.records)||!Number.isInteger(result.total))throw Error();data=result;failed=false;update();let shown=false;try{shown=sessionStorage.getItem(storageKey)===fingerprint(data.records);}catch(_){}if(popup&&data.total>0&&!shown)open();}catch(_){failed=true;update();}}
    async function loadPerformance(foreground=false){try{const r=await fetch('/api/notifications/performance',{credentials:'same-origin',cache:'no-store',samForeground:foreground,signal:typeof AbortSignal!=='undefined'?AbortSignal.timeout(6000):undefined});if(!r.ok)throw Error();const result=await r.json();if(!Array.isArray(result.records))throw Error();performance=result.records;performanceFailed=false;}catch(_){performanceFailed=true;}update();}
    alert.addEventListener('click',open);window.addEventListener('sam-approvals-changed',()=>load(false));window.addEventListener('sam-performance-changed',update);load(true);loadPerformance();window.setInterval?.(()=>{if(!document.hidden)loadPerformance();},30000);
  }
  fetch('/api/session',{credentials:'same-origin',cache:'no-store'}).then(async response=>{if(!response.ok)throw Error('Session unavailable');return response.json();}).then(data=>{approvalAlerts(data);identity.textContent=`Signed in: ${data.user.name} · ${data.user.role}`;const ps=data.permissions;if(!ps?.includes('evidence.read')){const profile=document.createElement('a');profile.href='/objects?type=user';profile.className='nav-item';profile.id='my-profile-link';profile.textContent='My profile';if(location.pathname==='/objects'){profile.classList.toggle('active',true);profile.setAttribute('aria-current','page');}nav.append(profile);}const insightsHome=document.querySelector('.insights-breadcrumbs a');if(insightsHome)insightsHome.href=ps?.includes('insights.read')?'/insights/query':'/insights/explorer';for(const tab of document.querySelectorAll('[data-insights-permission]')){tab.hidden=!ps?.includes(tab.dataset.insightsPermission)||(tab.dataset.insightsPermission==='collection.read' && tenant!=='DSUS');}    if(ps?.includes('integration.read') && tenant==='DSUS'){
      const integration=document.createElement('a');integration.href='/integration';integration.className='nav-item';integration.innerHTML='<span class="integration-nav-icon" aria-hidden="true"></span>Integration';
      nav.append(integration);sortNavigation();if(location.pathname==='/integration'){integration.classList.toggle('active',true);integration.setAttribute('aria-current','page');}
    }if(ps?.includes('collection.read')){const a=document.createElement('a');a.href='/endpoints';a.className='nav-item';a.innerHTML='<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="2" y="4" width="14" height="12" rx="2"/><path d="M9 16v4M5 20h8"/><rect x="18" y="8" width="4" height="12" rx="1"/></svg>Endpoints';if(location.pathname==='/endpoints')a.setAttribute('aria-current','page');nav.append(a);sortNavigation();}if(ps?.includes('insights.read') || (tenant==='DSUS' && ps?.includes('collection.read'))){const a=document.createElement('a');a.href=ps?.includes('insights.read')?'/insights':'/insights/explorer';a.className='nav-item';a.innerHTML='<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 3v18h17M8 17v-5M13 17V8M18 17V4"/></svg>Insights';if(location.pathname.startsWith('/insights')){a.classList.toggle('active',true);a.setAttribute('aria-current','page');}nav.append(a);sortNavigation();}for(const link of nav.querySelectorAll('.nav-item')){const path=new URL(link.href,location.href).pathname; if(tenant!=='DSUS' && ['/service','/access','/administrator','/ad'].includes(path)){link.hidden=true;continue;}if(link.id==='my-profile-link'){link.hidden=false;continue;}if(link.id==='admin-link'){link.hidden=!ps?.includes('collection.read');continue;}if(!ps){if(link.id==='access-link')link.hidden=data.user.role!=='admin';continue;}const capability=link.dataset.view||path==='/'?'portfolio.read':path==='/ad'?'ad.read':path==='/shadow-ai'||path.startsWith('/it')||path.startsWith('/objects')?'evidence.read':null;if(capability)link.hidden=!ps.includes(capability);if(link.id==='access-link')link.hidden=!['permissions.manage','access.read','contracts.read'].some(p=>ps.includes(p));}}).catch(()=>{identity.textContent='Signed in: unavailable';});
})();
