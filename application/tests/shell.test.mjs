// Small DOM harness: execute the real shared shell without a browser dependency.
// This verifies interactions, not rendering or visual acceptance.
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import vm from 'node:vm';
const source=await fs.readFile(process.env.SAM_SHELL_SOURCE||new URL('../web/shell.js',import.meta.url),'utf8');
class Element {
  constructor(tag='div'){this.tag=tag;this.children=[];this.attributes={};this.dataset={};this.handlers={};this.hidden=false;this.open=false;this.classList={toggle:(name,on)=>{const names=new Set(this.className.split(' ').filter(Boolean));on?names.add(name):names.delete(name);this.className=[...names].join(' ');}};}
  setAttribute(k,v){this.attributes[k]=String(v);if(k.startsWith('data-'))this.dataset[k.slice(5).replace(/-([a-z])/g,(_,c)=>c.toUpperCase())]=v;if(k==='hidden')this.hidden=true;}
  getAttribute(k){return this.attributes[k];} get id(){return this.attributes.id;} set id(v){this.attributes.id=v;}
  get className(){return this.attributes.class||'';} set className(v){this.attributes.class=v;}
  get href(){return new URL(this.attributes.href||'', 'http://localhost').href;}
  set href(v){this.attributes.href=v;}
  append(...children){for(const c of children){c.remove();c.parentElement=this;this.children.push(c);}}
  prepend(child){child.remove();child.parentElement=this;this.children.unshift(child);}
  remove(){if(this.parentElement)this.parentElement.children=this.parentElement.children.filter(c=>c!==this);this.parentElement=null;}
  replaceWith(child){const parent=this.parentElement,index=parent.children.indexOf(this);child.remove();parent.children[index]=child;child.parentElement=parent;this.parentElement=null;}
  matches(s){return s.startsWith('.')?this.className.split(' ').includes(s.slice(1)):s.startsWith('#')?this.id===s.slice(1):s.startsWith('[')?s.slice(1,-1) in this.attributes:this.tag===s;}
  querySelectorAll(s){return this.children.flatMap(c=>[...(c.matches(s)?[c]:[]),...c.querySelectorAll(s)]);}
  querySelector(s){return this.querySelectorAll(s)[0]||null;}
  closest(s){return this.matches(s)?this:this.parentElement?.closest(s);}
  contains(t){return t===this||this.children.some(c=>c.contains(t));}
  addEventListener(type,fn){(this.handlers[type]??=[]).push(fn);}
  fire(type,event={}){for(const fn of this.handlers[type]||[])fn(event);}
  focus(){this.focused=true;}
  set innerHTML(html){this.children=[];const stack=[this];for(const match of html.matchAll(/<\/?([\w-]+)([^>]*)>/g)){const [full,tag,attrs]=match;if(full.startsWith('</')){if(stack.length>1)stack.pop();continue;}const node=new Element(tag);for(const a of attrs.matchAll(/([\w-]+)(?:="([^"]*)")?/g))node.setAttribute(a[1],a[2]??'');stack.at(-1).append(node);if(!['img','input','meta','link','path','rect','circle','br'].includes(tag)&&!full.endsWith('/>'))stack.push(node);}}
}
async function setup(page,path,role='admin',saved='light',blocked=false,permissions=['portfolio.read','evidence.read','ad.read','insights.read','integration.read','collection.read','permissions.manage'],tenant='DSUS',tenantData=undefined,sessionFirst=false){
  const doc=new Element('document');doc.innerHTML=await fs.readFile(new URL('../web/'+page+'.html',import.meta.url),'utf8');doc.body=doc.querySelector('body');doc.documentElement=doc.querySelector('html');doc.createElement=tag=>new Element(tag);doc.getElementById=id=>doc.querySelector('#'+id);
  const win=new Element(),storage=new Map([['software-asset-manager-theme',saved]]),location=new URL(path,'http://localhost');
  win.samTenant=tenant;
  const requests=[];
  vm.runInNewContext(source,{MutationObserver:class{observe(){}},document:doc,window:win,location,URL,URLSearchParams,history:{replaceState(_,__,url){location.search=new URL(url).search;}},fetch:async path=>{requests.push(path);if(sessionFirst&&path==='/api/tenants')await new Promise(setImmediate);return {ok:true,json:async()=>path==='/api/tenants'?(tenantData||{root:{code:'DSUS',name:'Datasite'},tenants:[],administrator:false}):path==='/service/api/session'?({user:{name:'Operator <test>',role}}):({user:{name:'Operator <test>',role},permissions})};},localStorage:{getItem(k){if(blocked)throw Error();return storage.get(k);},setItem(k,v){if(blocked)throw Error();storage.set(k,v);}}});
  await new Promise(setImmediate);
  return {doc,win,storage,location,requests,menu:doc.querySelector('.app-menu'),picker:doc.querySelector('.theme-menu'),button:doc.querySelector('#theme-toggle')};
}
for(const [page,path,title] of [['index','/?view=reviews','Portfolio'],['shadow-ai','/shadow-ai','Shadow AI'],['it','/it','Entra ID'],['admin','/service','Collection Service'],['sources','/service/sources','Source explorer'],['objects','/objects?type=activity','User Activity'],['administrator','/administrator','Administrator'],['ad','/ad','Classic AD']]){
  const ui=await setup(page,path);
  assert.equal(ui.doc.querySelector('.product-name').textContent,'Asset Intelligence · '+title);
  assert.equal(ui.doc.querySelector('#identity').textContent,'Signed in: Operator <test> · admin');
  assert.equal(ui.doc.querySelectorAll('.navigation').length,1);
  assert.deepEqual(ui.menu.querySelectorAll('.nav-item').map(a=>a.dataset.view||((u)=>u.pathname==='/'?u.searchParams.get('view'):u.pathname)(new URL(a.href))),['portfolio','/endpoints','/shadow-ai','/insights','/integration','/it','/ad','/objects','/service','/administrator']);
  assert.ok(ui.menu.querySelectorAll('svg').length>=8,'preserve navigation icons');
  assert.equal(ui.doc.querySelector('#access-link').hidden,false);
  assert.equal(ui.picker.hidden,true);
  for(const mode of ['dark','datasite','light']){
    ui.button.fire('click');assert.equal(ui.picker.hidden,false);
    const option=ui.picker.querySelectorAll('button').find(b=>b.dataset.themeMode===mode);ui.picker.fire('click',{target:option});
    assert.equal(ui.doc.body.dataset.theme,mode);assert.equal(ui.storage.get('software-asset-manager-theme'),mode);assert.equal(option.getAttribute('aria-pressed'),'true');assert.equal(ui.picker.hidden,true);
  }
  ui.menu.open=true;ui.doc.fire('keydown',{key:'Escape'});assert.equal(ui.menu.open,false);assert.ok(ui.menu.querySelector('summary').focused);
  ui.button.fire('click');ui.doc.fire('keydown',{key:'Escape'});assert.ok(ui.picker.hidden);assert.ok(ui.button.focused);
  ui.button.fire('click');ui.doc.fire('click',{target:new Element()});assert.ok(ui.picker.hidden);
  ui.win.fire('storage',{key:'software-asset-manager-theme',newValue:'dark'});assert.equal(ui.doc.body.dataset.theme,'dark');
}
const viewer=await setup('index','/','viewer','light',false,['portfolio.read','evidence.read','ad.read','insights.read','integration.read','collection.read']);assert.equal(viewer.doc.querySelector('#admin-link').hidden,false);assert.ok(viewer.doc.querySelector('#access-link').hidden);
assert.equal(viewer.menu.querySelectorAll('[data-view]').length,0);assert.deepEqual(viewer.doc.querySelector('#portfolio-tabs').querySelectorAll('[data-view]').map(e=>e.dataset.view),['portfolio','approvals','reviews','renewals','quality']);assert.equal(viewer.doc.querySelector('.product-name').textContent,'Asset Intelligence · Portfolio');assert.ok(viewer.doc.querySelector('#review-count'));
for(const [saved,expected] of [['gray','light'],['unknown','light'],['dark','dark'],['datasite','datasite']])assert.equal((await setup('it','/it','admin',saved)).doc.body.dataset.theme,expected);
const blocked=await setup('it','/it','admin','dark',true);blocked.picker.fire('click',{target:blocked.picker.querySelectorAll('button')[1]});assert.equal(blocked.doc.body.dataset.theme,'dark');
console.log('PASS shared shell: seven pages, icons and badge, section titles, signed-in identity, role-aware links, three themes, persistence, blocked storage, Escape and outside dismissal');

const adOnly=await setup('ad','/ad','member','light',false,['ad.read']);
assert.equal(adOnly.doc.querySelector('#ad-link').hidden,false);
assert.equal(adOnly.doc.querySelector('#it-link').hidden,true);
assert.equal(adOnly.doc.querySelector('#shadow-ai-link').hidden,true);
assert.equal(adOnly.doc.querySelector('#access-link').hidden,true);
assert.ok(adOnly.menu.querySelectorAll('a').filter(a=>a.getAttribute('href')?.startsWith('/?')).every(a=>a.hidden));
const manager=await setup('administrator','/administrator','member','light',false,['permissions.manage']);
assert.equal(manager.doc.querySelector('#access-link').hidden,false);
assert.equal(manager.doc.querySelector('#admin-link').hidden,true);
console.log('PASS feature-aware navigation for AD-only and delegated permission manager accounts');

const tenantData={root:{code:'DSUS',name:'Datasite'},tenants:[{code:'ACME',name:'Acme',status:'Ready'}],administrator:true};
const tenant=await setup('it','/it?workspace=ACME','editor','dark',false,['portfolio.read','portfolio.write','evidence.read'],'ACME',tenantData);
assert.equal(tenant.doc.querySelector('.product-name').textContent,'Asset Intelligence · Entra ID · ACME');
for(const id of ['admin-link','access-link','ad-link'])assert.equal(tenant.doc.querySelector('#'+id).hidden,true);
const switcher=tenant.doc.querySelector('.tenant-switcher');assert.equal(switcher.querySelectorAll('a').length,2);
assert.equal(switcher.querySelectorAll('a')[1].getAttribute('href'),'/?workspace=ACME');
switcher.open=true;tenant.doc.fire('keydown',{key:'Escape'});assert.equal(switcher.open,false);assert.ok(switcher.querySelector('summary').focused);
assert.ok(tenant.doc.querySelector('#access-link').hidden);
const rootAdmin=await setup('it','/it','admin','light',false,undefined,'DSUS',tenantData);
assert.ok(rootAdmin.menu.querySelectorAll('a').some(a=>new URL(a.href).pathname==='/administrator'));
console.log('PASS tenant brand switcher, active code, keyboard dismissal, tenant-only hidden menus and root-only administration');

const rootOrder=rootAdmin.menu.querySelectorAll('.nav-item').map(a=>new URL(a.href).pathname);
assert.equal(rootOrder.indexOf('/integration')+1,rootOrder.indexOf('/it'));
assert.equal(rootOrder.filter(p=>p==='/administrator').length,1);
assert.ok(!rootOrder.includes('/tenants')&&!rootOrder.includes('/access'));
assert.ok(rootAdmin.menu.querySelector('.integration-nav-icon'));
console.log('PASS consolidated Administrator menu and Integration icon immediately above Entra ID');

const insights=await setup('insights','/insights','editor','light',false,['insights.read','evidence.read']);
const insightsLink=insights.menu.querySelectorAll('a').find(a=>new URL(a.href).pathname==='/insights');assert.ok(insightsLink);assert.equal(insightsLink.getAttribute('aria-current'),'page');assert.ok(insightsLink.querySelector('svg'));
assert.ok(!adOnly.menu.querySelectorAll('a').some(a=>new URL(a.href).pathname==='/insights'));
console.log('PASS Insights permission-aware navigation, current page and shared icon');

for(const sessionFirst of [false,true]){
  for(const [page,path] of [['admin','/service'],['sources','/service/sources'],['index','/'],['insights','/insights']]){
    const ui=await setup(page,path,'admin','light',false,['insights.read','evidence.read','portfolio.read','integration.read','collection.read'],'DSUS',tenantData,sessionFirst);
    assert.ok(ui.requests.includes('/api/session'),'navigation must use the platform permission contract on every page');
    assert.ok(!ui.requests.includes('/service/api/session'),'collector role-only session cannot authorize platform menu items');
    const links=ui.menu.querySelectorAll('.nav-item');
    const paths=links.map(a=>a.dataset.view||new URL(a.href).pathname);
    const insights=links.filter(a=>new URL(a.href).pathname==='/insights');
    assert.equal(insights.length,1);assert.equal(insights[0].hidden,false);
    assert.equal(paths.indexOf('/insights')+1,paths.indexOf('/integration'));
    assert.equal(paths.indexOf('/integration')+1,paths.indexOf('/it'));
  }
}
for(const page of ['admin','sources']){
  const denied=await setup(page,'/service'+(page==='sources'?'/sources':''),'editor','light',false,['evidence.read']);
  assert.ok(!denied.menu.querySelectorAll('a').some(a=>new URL(a.href).pathname==='/insights'),'role alone must not grant Insights');
}
console.log('PASS collector/source Insights navigation uses platform permissions; stable order in either fetch-completion order; denied permission remains hidden');

const viewerModules=await setup('it','/it','viewer','light',false,['portfolio.read','evidence.read','ad.read','insights.read','integration.read','collection.read']);
for(const path of ['/insights','/integration','/service','/it','/ad'])assert.ok(viewerModules.menu.querySelectorAll('a').some(a=>new URL(a.href).pathname===path&&!a.hidden),path+' must be available to a viewer');
assert.equal(viewerModules.doc.querySelector('#access-link').hidden,true);
const collectorOnly=await setup('admin','/service','member','light',false,['collection.read']);
assert.equal(collectorOnly.doc.querySelector('#admin-link').hidden,false);
assert.equal(collectorOnly.doc.querySelector('#it-link').hidden,true);
assert.ok(!collectorOnly.menu.querySelectorAll('a').some(a=>new URL(a.href).pathname==='/integration'));
console.log('PASS viewer business modules and collection-only delegated navigation');

for(const [page,path,permission] of [['insights','/insights/query','insights.read'],['sources','/insights/explorer','collection.read']]){
 const ui=await setup(page,path,'member','light',false,[permission]);
 const link=ui.menu.querySelectorAll('a').find(a=>new URL(a.href).pathname.startsWith('/insights'));
 assert.equal(link.getAttribute('aria-current'),'page');
 for(const tab of ui.doc.querySelectorAll('[data-insights-permission]'))assert.equal(tab.hidden,tab.dataset.insightsPermission!==permission);
 assert.ok(ui.doc.querySelector('.insights-breadcrumbs'));
}
const targetInsights=await setup('insights','/insights/query','admin','light',false,['insights.read','collection.read'],'VALU8');
assert.equal(targetInsights.doc.querySelectorAll('[data-insights-permission]').find(a=>a.dataset.insightsPermission==='collection.read').hidden,true);
console.log('PASS canonical Insights tabs, breadcrumbs, delegated Explorer access and tenant isolation');

const personal=await setup('objects','/objects?type=user','member','light',false,[]);
assert.equal(personal.doc.querySelector('#my-profile-link').hidden,false);
assert.equal(new URL(personal.doc.querySelector('#my-profile-link').href).search,'?type=user');
assert.equal(personal.doc.querySelector('#it-link').hidden,true);
assert.equal(personal.doc.querySelector('#access-link').hidden,true);
assert.equal(personal.doc.querySelector('#admin-link').hidden,true);
console.log('PASS ungrouped member sees personal profile navigation without module grants');
