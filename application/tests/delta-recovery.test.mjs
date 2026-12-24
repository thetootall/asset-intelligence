// Execute the real status UI with synthetic API responses; no browser dependency.
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import vm from 'node:vm';
const source=await fs.readFile(new URL('../web/delta.js',import.meta.url),'utf8');
const links=await fs.readFile(new URL('../web/portal-links.js',import.meta.url),'utf8');
class Element {
  constructor(){this.children=[];this.handlers={};this.value='';this.dataset={};}
  focus(){this.focused=true;}
  querySelector(){return this.children.find(c=>!c.disabled);}
  append(...children){this.children.push(...children);}
  replaceChildren(...children){this.children=children;}
  get childNodes(){return this.children;}
  addEventListener(name,fn){this.handlers[name]=fn;}
  setAttribute(name,value){(this.attributes??={})[name]=value;}
  querySelectorAll(selector){return this.children.flatMap(c=>c.children).filter(c=>c.type==='checkbox'&&(selector!=='input:checked'||c.checked));}
}
async function setup(status,deferred,options={}){
  const nodes=new Map(),calls=[],window=options.window || {};
  const document={getElementById(id){if(!nodes.has(id))nodes.set(id,new Element());return nodes.get(id);},createElement(){return new Element();},addEventListener(){}};
  const guid='bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
  const run={id:'run',created_at:'2026-10-07T14:17:18Z',completed_at:'2026-10-07T15:00:07Z',sources:['provisioning'],source_id:'provisioning',stage:status==='Failed'?'Hydrating':'Completed',status,total:3122,processed:1328,message:status==='Failed'?'Provisioning application missing':'All selected sources committed; 1 new application deferred'};
  const details={run,counts:[],events:[],sources:[{source_id:'provisioning',tenant_id:'11111111-1111-4111-8111-111111111111',discovered:3122,checked:1328,committed:status==='Succeeded',unresolved_reference_count:deferred?1:0,deferred_parent_ids:deferred?[guid]:[],missing_parent_ids:deferred?[]:[guid]}]};
  Object.assign(run,options.run || {});
  if(options.sources)details.sources=options.sources;
  if(options.counts)details.counts=options.counts;
  if(options.enhancements)details.enhancements=options.enhancements;
  if(options.parent_run)details.parent_run=options.parent_run;
  let tick;
  details.unresolved_references=deferred?[{SourceId:'provisioning',ObjectId:guid,ObjectName:'Example app',DependencySource:'groups',DependencyObjectId:guid,Reason:'Group absent from accepted data'}]:[];
  const context=vm.createContext({document,window,URLSearchParams,Date,setTimeout(fn){tick=fn;},clearTimeout(){},fetch:async(path,request)=>{
    calls.push({path,options:request});
    const otherRun=options.runs?.find(r=>path.endsWith('/'+r.id));
    const body=path.includes('/plan?')?{sources:options.plan || options.supported || ['provisioning']}:path.includes('/changes?')?{rows:[]}:otherRun?{...details,run:otherRun}:path.endsWith('/run')?details:{runs:options.runs || (options.empty?[]:[run]),supported_sources:options.supported || ['provisioning'],can_collect:options.canCollect!==false,job_configured:options.configured!==false,retained:options.retained || []};
    if(options.readiness)body.readiness=options.readiness;
    if(options.nightly)body.nightly_schedule=options.nightly;
    return {ok:true,json:async()=>body};
  }});
  vm.runInContext(links,context);vm.runInContext(source,context);await new Promise(setImmediate);
  return {nodes,calls,guid,run,details,tick:()=>tick()};
}
function flatten(el){return [el,...el.children.flatMap(flatten)];}
const failed=await setup('Failed',false),panel=failed.nodes.get('delta-recovery');
assert.equal(panel.hidden,false);
assert.ok(flatten(panel).some(e=>e.textContent?.includes('1,328 successful provisioning partitions saved')));
const link=flatten(panel).find(e=>e.href);assert.ok(link.href.includes(failed.guid));assert.equal(link.target,'_blank');assert.equal(link.rel,'noopener noreferrer');
assert.equal(failed.nodes.get('delta-retry').hidden,false);
await failed.nodes.get('delta-retry').handlers.click();
assert.ok(failed.calls.some(c=>c.path.endsWith('/run/retry')&&c.options.method==='POST'&&c.options.headers['X-Requested-With']==='software-asset-manager'));
const completed=await setup('Succeeded',true);
assert.equal(completed.nodes.get('delta-retry').hidden,true);
assert.ok(completed.nodes.get('delta-progress').textContent.includes('deferred'));
assert.ok(flatten(completed.nodes.get('delta-recovery')).some(e=>e.textContent?.includes('enterprise-first delta')));
assert.ok(flatten(completed.nodes.get('delta-recovery')).some(e=>e.textContent?.includes('Unsupported enrichment remains unknown')));
assert.ok(completed.nodes.get('delta-outcome').textContent.includes('1 unresolved data flags'));
console.log('PASS recovery UI: visible failure, retained progress, safe Entra link, resume request, completed deferred scope');

const order=['enterprise','users','groups','assignments','provisioning','packages','governance','access'];
const active=await setup('Running',false,{
  supported:[...order].reverse(),run:{sources:order,source_id:'groups',stage:'Hydrating',processed:5768,total:7167},
  retained:order.map(id=>({id,record_count:7000,status:'Complete',source_completed_at:'2026-10-07T15:00:00Z'})),
  counts:[{source_id:'enterprise',change_type:'Added',count:6},{source_id:'enterprise',change_type:'Removed',count:2},{source_id:'enterprise',change_type:'Changed',count:1030},{source_id:'groups',change_type:'Added',count:20}],
  sources:[{source_id:'users',checked:3806,discovered:3806,committed:true},{source_id:'groups',checked:5768,discovered:7167,committed:false},{source_id:'enterprise',checked:3124,discovered:3124,committed:true}]
});
let cards=active.nodes.get('delta-source-summary').children;
assert.deepEqual(cards.map(c=>c.children[0].children[0].textContent),order);
assert.deepEqual(cards.map(c=>c.className.split(' ').at(-1)),['complete','complete','running','waiting','waiting','waiting','waiting','waiting']);
assert.ok(cards[2].children.some(c=>c.textContent==='5,768 / 7,167 groups checked'));
assert.ok(cards[3].children.some(c=>c.textContent==='7,000 retained records'));
const changes=card=>flatten(card).find(c=>c.className==='delta-source-changes');
assert.equal(changes(cards[0]).children.map(c=>c.textContent).join(''),'(+6, −2, 1,030)');
assert.deepEqual(changes(cards[0]).children.filter(c=>c.className).map(c=>c.className),['delta-added','delta-removed','delta-changed']);
assert.equal(changes(cards[0]).attributes['aria-label'],'6 added, 2 removed, 1,030 changed');
assert.equal(changes(cards[1]).children.map(c=>c.textContent).join(''),'(+0, −0, 0)');
assert.equal(changes(cards[2]),undefined,'Uncommitted source must not show completed change totals');
assert.equal(changes(cards[3]),undefined);
assert.equal(active.nodes.get('delta-start').disabled,false);
assert.equal(active.nodes.get('delta-source-fieldset').disabled,false);
assert.ok(active.nodes.get('delta-sources').querySelectorAll('input').every(i=>!i.disabled));
assert.ok(!active.nodes.get('delta-controls').className.includes('is-locked'));
assert.equal(active.nodes.get('delta-availability').hidden,true);
assert.equal(active.nodes.get('delta-plan').hidden,true);
// Polling updates counts and advances only accepted sources to green.
active.details.sources[1].checked=7167;active.details.sources[1].committed=true;active.run.source_id='assignments';
await active.tick();cards=active.nodes.get('delta-source-summary').children;
assert.ok(cards[2].className.endsWith('complete'));assert.ok(cards[3].className.endsWith('running'));
assert.ok(cards[2].children.some(c=>c.textContent==='7,167 / 7,167 groups checked'));
assert.equal(changes(cards[2]).children.map(c=>c.textContent).join(''),'(+20, −0, 0)','Newly committed card shows only its own changes');
active.run.status='Succeeded';active.run.stage='Completed';await active.tick();
assert.equal(active.nodes.get('delta-start').disabled,false);assert.equal(active.nodes.get('delta-source-fieldset').disabled,false);
const inputs=active.nodes.get('delta-sources').querySelectorAll('input');inputs.forEach(i=>i.checked=false);await inputs[0].handlers.change();
assert.equal(active.nodes.get('delta-start').disabled,true,'No-selection play must be disabled');
assert.ok(failed.nodes.get('delta-source-summary').children[0].className.endsWith('failed'));
const idle=await setup('Succeeded',false,{empty:true,supported:order,plan:order,retained:[]});
assert.equal(idle.nodes.get('delta-source-summary').children.length,8);
assert.ok(idle.nodes.get('delta-source-summary').children.every(c=>c.className.endsWith('waiting')));
console.log('PASS collector UX: processing order, grey/blue/green and failure states, live counts, retained-vs-checked labels, locked options/play, completion unlock and empty selection');
let tenantSummary;
const tenant=await setup('Failed',false,{supported:['enterprise','users','m365'],readiness:{can_collect:false},window:{SamCollector:{target:true,source:'m365',deltaBase:'/service/api/tenants/VALU8/delta',update(data){tenantSummary=data;}}}});
assert.ok(tenant.calls.every(call=>call.path.startsWith('/service/api/tenants/VALU8/delta')),'All status, plan, history and changes requests must stay in the selected tenant');
assert.deepEqual(tenant.nodes.get('delta-sources').querySelectorAll('input:checked').map(input=>input.value),['m365']);
assert.equal(tenant.nodes.get('delta-start').disabled,true,'Expired readiness must prevent launch');
assert.equal(tenant.nodes.get('delta-retry').disabled,true,'Expired readiness must prevent resume');
assert.equal(tenantSummary.readiness.can_collect,false);
const tenantReady=await setup('Succeeded',false,{supported:['m365'],readiness:{can_collect:true},window:{SamCollector:{target:true,source:'m365',deltaBase:'/service/api/tenants/VALU8/delta',update(){}}}});
await tenantReady.nodes.get('delta-start').handlers.click();
const launch=tenantReady.calls.find(call=>call.options.method==='POST');
assert.equal(launch.path,'/service/api/tenants/VALU8/delta');
assert.deepEqual(JSON.parse(launch.options.body),{sources:['m365'],initial:false},'Existing tenant M365 uses delta, never a reset/initial import');
console.log('PASS tenant collector routing, M365 selection, shared status and readiness gates');

const m365=await setup('Succeeded',false,{run:{sources:['m365'],source_id:'m365'},supported:['m365'],sources:[{source_id:'m365',checked:1,discovered:1,committed:true}],retained:[{id:'m365',record_count:1,report_summary:{user_profiles:100,exchange:90,onedrive:80,teams:0,subscriptions:5,capabilities:[{id:'exchange',status:'Available'},{id:'onedrive',status:'Available'},{id:'teams',status:'Unavailable'},{id:'licensing',status:'Available'}]}}]});
const m365Nodes=flatten(m365.nodes.get('delta-source-summary'));
assert.ok(m365Nodes.some(n=>n.textContent==='105 retained records'));
assert.ok(m365Nodes.some(n=>n.textContent?.startsWith('100 user profiles')));
const reportText=n=>flatten(n).map(child=>child.textContent||'').filter(Boolean).join(' ');
assert.ok(m365Nodes.some(n=>n.href && reportText(n)==='Teams: Unavailable'));
assert.ok(m365Nodes.some(n=>n.href?.includes('UserMetrics') && reportText(n)==='Exchange: 90 records'));
assert.ok(!m365Nodes.some(n=>n.textContent==='1 retained records'));
assert.ok(!m365Nodes.some(n=>n.className==='delta-source-changes'),'Do not present wrapper changes as record changes');
for(const [summary,expected] of [[null,'No accepted record count'],[{user_profiles:0,subscriptions:0},'0 retained records'],[{user_profiles:7,subscriptions:2},'9 retained records']]) {
  const state=await setup('Running',false,{run:{sources:['m365'],source_id:'m365'},supported:['m365'],sources:[{source_id:'m365',checked:0,discovered:1}],retained:[{id:'m365',record_count:1,report_summary:summary}]});
  assert.ok(flatten(state.nodes.get('delta-source-summary')).some(n=>n.textContent===expected));
}
console.log('PASS M365 contained record counts, unknown/zero/running retention, unavailable capability and evidence links');

const targetReports=await setup('Succeeded',false,{run:{sources:['m365'],source_id:'m365'},supported:['m365'],sources:[{source_id:'m365',checked:1,discovered:1,committed:true}],retained:[{id:'m365',record_count:1,report_summary:{user_profiles:2,exchange:2,onedrive:2,teams:2,subscriptions:1,capabilities:[{id:'exchange',status:'Available'}]}}],window:{SamCollector:{target:true,code:'VALU8',deltaBase:'/service/api/tenants/VALU8/delta',update(){}}}});
assert.ok(flatten(targetReports.nodes.get('delta-source-summary')).some(n=>n.href==='/integration?tenant=VALU8&platform=exchange#m365'));

const enhanced=await setup('Succeeded',false,{supported:['users','entra_soa','exchange_soa'],plan:['users'],enhancements:[{source_id:'entra_soa',run_id:'entra-child',status:'Failed'},{source_id:'exchange_soa',run_id:null,status:'Waiting for worker'}]});
assert.deepEqual(enhanced.nodes.get('delta-sources').querySelectorAll('input:checked').map(i=>i.value),['users']);
const enhancementPanel=flatten(enhanced.nodes.get('delta-source-summary'));
assert.ok(enhancementPanel.some(n=>n.textContent==='Entra user / group SoA'));
assert.ok(enhancementPanel.some(n=>n.textContent==='Resume unfinished step'));
assert.ok(enhanced.nodes.get('delta-outcome').textContent.startsWith('Completed'));
const child=await setup('Failed',false,{parent_run:'parent'});
assert.ok(flatten(child.nodes.get('delta-recovery')).some(n=>n.textContent==='View successful parent collection'));
console.log('PASS optional post-success enhancement selection, independent failure status, retry route and parent link');

const intake=await setup('Succeeded',false,{supported:['exchange_soa','svr','entra_soa','m365','users'],run:{sources:['users'],source_id:'users'},sources:[{source_id:'users',checked:100,discovered:100,committed:true}],enhancements:[
  {source_id:'entra_soa',run_id:'entra-child',status:'Succeeded',source:{checked:150,discovered:150,committed:true,record_progress:{users:100,groups:50,unknown:1}},counts:[{source_id:'entra_soa',change_type:'Added',count:10},{source_id:'entra_soa',change_type:'Changed',count:3}]},
  {source_id:'exchange_soa',run_id:'exchange-child',status:'Failed',message:'Mailbox read failed',source:{checked:0,discovered:100,committed:false},counts:[]}
]});
assert.ok(flatten(intake.nodes.get('delta-source-summary')).some(n=>n.textContent==='1 records with unknown authority — sync behavior not found'));
const steps=intake.nodes.get('delta-source-summary').children;
assert.deepEqual(steps.slice(-2).map(c=>c.children[0].children[0].textContent),['Entra user / group SoA','Exchange SoA']);
assert.equal(changes(steps.at(-2)).title,'10 added · 0 removed · 3 changed');
assert.ok(flatten(steps.at(-2)).some(n=>n.textContent==='150 / 150 directory authority records checked'));
assert.ok(flatten(steps.at(-1)).some(n=>n.textContent==='0 / 100 user authority records checked'));
assert.ok(!flatten(steps.at(-1)).some(n=>n.className==='delta-source-changes'),'Failed reads must not claim zero accepted differences');
await flatten(steps.at(-1)).find(n=>n.textContent==='Resume unfinished step').handlers.click();
assert.ok(intake.calls.some(c=>c.path.endsWith('/exchange-child/retry')&&c.options.method==='POST'));
assert.ok(intake.nodes.get('delta-outcome').textContent.includes('1 failed'));
console.log('PASS separate bottom SoA steps, real record/change counts, explicit failures and independent retry');

const readOnly=await setup('Failed',false,{canCollect:false});
assert.equal(readOnly.nodes.get('delta-start').disabled,true);
assert.equal(readOnly.nodes.get('delta-retry').disabled,true);
console.log('PASS collection readers cannot start or resume from the UI');

const defender=await setup('Failed',false,{supported:['entra_devices','defender_cloud_apps','defender_endpoint'],run:{sources:['defender_cloud_apps'],source_id:'defender_cloud_apps',message:'Cloud Apps app 52237: HTTP 429'},sources:[{source_id:'defender_cloud_apps',checked:18,discovered:120}],retained:[{id:'defender_cloud_apps',record_count:0}]});
assert.ok(flatten(defender.nodes.get('delta-source-summary')).some(n=>n.textContent==='Defender for Cloud Apps'));
assert.ok(flatten(defender.nodes.get('delta-source-summary')).some(n=>n.textContent==='Cloud Apps app 52237: HTTP 429'));
assert.equal(defender.nodes.get('delta-feedback').textContent,'Cloud Apps app 52237: HTTP 429');
assert.ok(flatten(defender.nodes.get('delta-source-summary')).some(n=>n.textContent==='18 / 120 app stream records checked'));
assert.ok(flatten(defender.nodes.get('delta-source-summary')).some(n=>n.textContent==='0 published records'));
assert.ok(flatten(defender.nodes.get('delta-source-summary')).some(n=>n.textContent==='18 saved app partitions available for resume'));
const endpoint=await setup('Succeeded',false,{supported:['defender_cloud_apps','defender_endpoint'],run:{sources:['defender_cloud_apps'],source_id:'defender_cloud_apps'},sources:[{source_id:'defender_cloud_apps',checked:120,discovered:120,committed:true}],enhancements:[{source_id:'defender_endpoint',run_id:'endpoint-child',status:'Failed',message:'Endpoint day-03: HTTP 403',source:{checked:3,discovered:30,committed:false}}]});
assert.ok(flatten(endpoint.nodes.get('delta-source-summary')).some(n=>n.textContent==='3 / 30 daily slices checked'));
await flatten(endpoint.nodes.get('delta-source-summary')).find(n=>n.textContent==='Resume unfinished step').handlers.click();
assert.ok(endpoint.calls.some(c=>c.path.endsWith('/endpoint-child/retry')));
const defenderChoice=await setup('Succeeded',false,{empty:true,supported:['entra_devices','defender_cloud_apps','defender_endpoint'],window:{SamCollector:{source:'shadow_ai',update(){}}}});
assert.deepEqual(defenderChoice.nodes.get('delta-sources').querySelectorAll('input:checked').map(i=>i.value),['entra_devices','defender_cloud_apps','defender_endpoint']);
console.log('PASS Defender separate cards, app/day progress, visible errors, independent child retry and Entra device selection');

const scenarioSources=['svr','sdhc_guests','enterprise','users','groups','assignments','provisioning','packages','governance','access','m365','entra_devices','intune_devices','defender_devices','defender_peripherals','defender_software_evidence','defender_cloud_apps','defender_endpoint','entra_soa','exchange_soa'];
const scenarioUI=await setup('Succeeded',false,{empty:true,supported:scenarioSources,plan:['enterprise','users','m365']});
await scenarioUI.nodes.get('delta-clear').handlers.click();
assert.equal(scenarioUI.nodes.get('delta-sources').querySelectorAll('input:checked').length,0);
assert.equal(scenarioUI.nodes.get('delta-start').disabled,true);
const scenarioButtons=scenarioUI.nodes.get('delta-scenarios').children;
for(const [id,expected] of Object.entries({jira:['svr','sdhc_guests'],entra:['users','groups','access','entra_soa','exchange_soa'],m365:['m365'],devices:['entra_devices','intune_devices','defender_devices','defender_peripherals'],binary:['defender_software_evidence'],apps:['enterprise','assignments','provisioning','packages','governance','defender_cloud_apps'],endpoint:['defender_endpoint']})) {
  await scenarioButtons.find(b=>b.dataset.scenario===id).handlers.click();
  assert.deepEqual(scenarioUI.nodes.get('delta-sources').querySelectorAll('input:checked').map(i=>i.value),expected);
  assert.ok(scenarioUI.calls.at(-1).path.includes('/plan?'));
  assert.equal(scenarioUI.nodes.get('delta-scenarios').hidden,true);
}
assert.ok(scenarioUI.nodes.get('delta-plan').textContent.includes('Also required:'));
assert.ok(!scenarioUI.calls.some(c=>c.options?.method==='POST'),'Presets must never start a run');
assert.equal(scenarioUI.nodes.get('delta-feedback').hidden,true);
const authorityInput=scenarioUI.nodes.get('delta-sources').querySelectorAll('input').find(i=>i.value==='entra_soa');
assert.ok(authorityInput.title.includes('Configure Entra and Exchange permissions separately'));
assert.equal(authorityInput.attributes['aria-description'],authorityInput.title);
assert.ok(!flatten(scenarioUI.nodes.get('delta-sources')).some(n=>n.textContent?.includes('Selected authority enhancements')));
await scenarioButtons.find(b=>b.dataset.scenario==='entra').handlers.click();
await scenarioUI.nodes.get('delta-start').handlers.click();
assert.ok(scenarioUI.nodes.get('delta-feedback').textContent.includes('will run as separate jobs after successful collection'));
const lockedScenario=await setup('Running',false);
assert.equal(lockedScenario.nodes.get('delta-clear').disabled,false);
assert.equal(lockedScenario.nodes.get('delta-scenario-toggle').disabled,false);
assert.equal(readOnly.nodes.get('delta-scenario-toggle').disabled,true);
console.log('PASS clear all and scenario replacement, dependency preview, authority selection and no automatic collection');

const publishing=await setup('Running',false,{run:{source_id:'defender_software_evidence',sources:['defender_software_evidence'],stage:'Committing',processed:4,total:481,message:'Publishing evidence, change history and checkpoint in one transaction'}});
assert.equal(publishing.nodes.get('delta-progress').textContent,'Binary execution evidence · Saving evidence · 4 of 481 saved');
assert.ok(!flatten(publishing.nodes.get('delta-source-summary')).some(n=>n.textContent?.includes('one transaction')));
console.log('PASS publication progress uses readable source names and durable saved counts');

const parallel=await setup('Running',false,{runs:['Entra','Applications','Devices','M365'].map((group,i)=>({id:`parallel-${i}`,job_group:group,status:i===3?'Queued':'Running',stage:i===3?'Waiting':'Hydrating',sources:['users'],source_id:'users',processed:2,total:4,created_at:'2026-11-11T12:00:00Z',waiting_for:i===3?{run_id:'parallel-0'}:null,message:i===3?'Waiting for users':'Reading'}))});
assert.equal(parallel.nodes.get('delta-active-jobs').children.length,4);
assert.equal(parallel.nodes.get('delta-start').disabled,false);
assert.ok(flatten(parallel.nodes.get('delta-active-jobs')).some(n=>n.textContent==='M365 · Waiting'));
assert.ok(flatten(parallel.nodes.get('delta-active-jobs')).some(n=>n.textContent==='View prerequisite job'));
console.log('PASS four active job cards, dependency navigation and unlocked concurrent source selection');

const history=await setup('Running',false,{
  supported:['svr','defender_software_evidence'],
  run:{sources:['defender_software_evidence'],source_id:'defender_software_evidence',job_group:'Devices',job_label:'Binary execution evidence'},
  retained:[{id:'svr',last_error:'Frozen prerequisite versions differ from the plan'}]
});
const oldIssue=history.nodes.get('delta-source-summary').children.find(c=>c.children[0].children[0].textContent==='SVR');
assert.ok(flatten(oldIssue).some(e=>e.textContent==='Not selected'));
assert.ok(!flatten(oldIssue).some(e=>e.className?.includes('error-notice')));
assert.ok(flatten(oldIssue).some(e=>e.title==='Frozen prerequisite versions differ from the plan'&&e.tabIndex===0));
assert.ok(history.nodes.get('delta-runs').children[0].textContent.startsWith('Binary execution evidence '));
assert.ok(flatten(history.nodes.get('delta-active-jobs')).some(e=>e.textContent?.startsWith('Binary execution evidence ')));
console.log('PASS source-specific history labels and previous-issue tooltip on unselected source');

// A completed run was previously downloading identical changes every three seconds.
const stable=await setup('Succeeded',false);
const changeRequests=()=>stable.calls.filter(c=>c.path.includes('/changes?')).length;
assert.equal(changeRequests(),1);
await stable.tick();
assert.equal(changeRequests(),1,'unchanged run reuses its changes page');
stable.details.counts.push({source_id:'provisioning',change_type:'Added',count:1});
await stable.tick();
assert.equal(changeRequests(),2,'newly committed changes invalidate the page');
stable.nodes.get('delta-search').value='another app';
await stable.nodes.get('delta-filter').handlers.submit({preventDefault(){}});
await new Promise(setImmediate);
assert.equal(changeRequests(),3,'explicit filters request a fresh page');
console.log('PASS unchanged changes pages are reused; publication and filters refresh them');

const nightly=await setup('Succeeded',false,{nightly:{enabled:true,scenarios:[{id:'entra',label:'Entra',hour:1,parent:null},{id:'devices',label:'Devices',hour:1,parent:'entra'},{id:'jira',label:'Jira',hour:2,parent:'apps'}],slots:[{scenario:'devices',day:'2026-11-20',status:'Waiting',message:'Waiting for successful entra collection and follow-ups'},{scenario:'jira',day:'2026-11-20',status:'Waiting',message:'Could not queue Jira: configure connector'}]}});
assert.equal(nightly.nodes.get('delta-nightly').hidden,false);
assert.ok(flatten(nightly.nodes.get('delta-nightly')).some(n=>n.textContent==='After Entra succeeds'));
assert.ok(flatten(nightly.nodes.get('delta-nightly')).some(n=>n.className==='notice error-notice'));
assert.equal(idle.nodes.get('delta-nightly').hidden,true);
console.log('PASS nightly schedule status, dependency labels and visible configuration failures');

const clocked=await setup('Running',false,{
 supported:['defender_devices','defender_software_evidence','intune_devices'],
 run:{sources:['defender_devices','intune_devices'],source_id:'defender_devices',stage:'Committing',updated_at:'2026-11-25T23:10:00Z'},
 retained:['defender_devices','defender_software_evidence','intune_devices'].map(id=>({id,source_completed_at:'2026-11-20T13:01:12Z'})),
 enhancements:[{source_id:'defender_software_evidence',status:'Running',updated_at:'2026-11-25T23:11:00Z'}]
});
const cardTime=(app,label)=>flatten(app.nodes.get('delta-source-summary').children.find(c=>c.children[0].children[0].textContent===label)).find(e=>e.className==='delta-source-updated');
assert.equal(cardTime(clocked,'Defender devices').attributes.datetime,'2026-11-25T23:10:00Z');
assert.equal(cardTime(clocked,'Binary execution evidence').attributes.datetime,'2026-11-25T23:11:00Z');
assert.equal(cardTime(clocked,'Intune devices').attributes.datetime,'2026-11-20T13:01:12Z');
assert.ok(cardTime(clocked,'Intune devices').textContent.startsWith('Last completed'));
clocked.run.updated_at='2026-11-25T23:12:00Z';await clocked.tick();
assert.equal(cardTime(clocked,'Defender devices').attributes.datetime,'2026-11-25T23:12:00Z');
console.log('PASS timestamps: durable progress advances on polling, enhancement has its own clock, waiting source retains completion date');

const nightlyStats=await setup('Succeeded',false,{nightly:{enabled:true,scenarios:['entra','devices','apps'].map(id=>({id,label:id,hour:1,parents:[]})),slots:['Succeeded','Running','Failed'].map((status,i)=>({scenario:['entra','devices','apps'][i],status,day:'2026-11-26',run_id:'run',created_at:'2026-11-26T07:00:00Z',completed_at:status==='Running'?null:'2026-11-26T07:34:00Z',changes:{Added:1,Removed:0,Changed:177,NotObserved:9}}))}});
const nightlyCards=flatten(nightlyStats.nodes.get('delta-nightly')).filter(n=>n.className?.includes('nightly-job'));
assert.deepEqual(nightlyCards.map(c=>c.className),['delta-job nightly-job complete','delta-job nightly-job running','delta-job nightly-job failed']);
assert.ok(flatten(nightlyCards[0]).some(n=>n.textContent==='1:00 AM (runtime: 34 min)'));
for(const card of nightlyCards){const badge=card.children.find(n=>n.className==='delta-source-changes');assert.ok(badge.attributes['aria-label'].includes('1 added · 0 removed · 177 changed'));assert.ok(card.children.indexOf(badge)<card.children.findIndex(n=>n.textContent==='View run'));}
console.log('PASS nightly runtime, committed change totals, outcome colors and badge position');

const cancelButton = state => flatten(state.nodes.get('delta-recovery')).find(e=>e.textContent==='Cancel inactive job');
const waiting = await setup('Queued',false,{run:{stage:'Waiting'},window:{prompt:()=> '  Superseded by a newer plan  '}});
assert.ok(cancelButton(waiting));
await cancelButton(waiting).handlers.click();
const cancelRequest=waiting.calls.find(c=>c.path.endsWith('/run/cancel'));
assert.equal(cancelRequest.options.method,'POST');
assert.equal(cancelRequest.options.headers['X-Requested-With'],'software-asset-manager');
assert.deepEqual(JSON.parse(cancelRequest.options.body),{reason:'Superseded by a newer plan'});
for(const state of [
  active,
  await setup('Queued',false,{run:{stage:'Launching'}}),
  await setup('Failed',false,{canCollect:false}),
  tenant
]) assert.equal(cancelButton(state),undefined);
const declined=await setup('Failed',false,{window:{prompt:()=>null}});
await cancelButton(declined).handlers.click();
assert.ok(!declined.calls.some(c=>c.path.endsWith('/cancel')));
const cancelled=await setup('Cancelled',false,{run:{stage:'Cancelled',message:'Cancelled by operator: superseded'}});
assert.equal(cancelButton(cancelled),undefined);
assert.equal(cancelled.nodes.get('delta-retry').hidden,true);
assert.equal(cancelled.nodes.get('delta-progress-bar').hidden,true);
assert.ok(cancelled.nodes.get('delta-outcome').textContent.startsWith('Cancelled'));
console.log('PASS cancellation UI: exact inactive run, admin and tenant gates, reason, terminal history');
