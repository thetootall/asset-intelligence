"use strict";
// Shared connector configuration; every connection authenticates an individual.
window.SamMcp = (() => {
  const $=id=>document.getElementById(id);
  let data=null, selected=null, busy=false, sequence=0, approvedClients=[];
  const pages=new Map();
  const cell=(row,value)=>{const e=document.createElement('td');e.textContent=value??'—';row.append(e);return e;};
  const message=(text,error=false)=>{const e=$('mcp-message');e.textContent=text;e.className=error?'notice error-notice':'section-hint';$('mcp-user-message').textContent=error?text:'';$('mcp-user-message').hidden=!error;};
  async function request(path,body){
    const response=await fetch('/api/mcp/'+path,{method:body?'PUT':'GET',credentials:'same-origin',cache:'no-store',headers:{'Content-Type':'application/json','X-Requested-With':'software-asset-manager'},...(body?{body:JSON.stringify(body)}:{})});
    const value=await response.json();if(!response.ok)throw Error(value.error||`MCP request failed (${response.status}).`);return value;
  }
  function policy(){return data?.users.find(p=>p.object_id===selected?.id&&p.directory_id===selected?.tenant);}
  function select(record){selected=record||null;const p=policy();$('mcp-user-enabled').checked=p?.enabled||false;$('mcp-user-revoke').checked=false;$('mcp-user-reason').value='';$('mcp-user-save').disabled=!selected||busy;$('mcp-selected-user').textContent=record?(record.upn||record.name||record.id):'Select a user to manage access.';}
  function openUser(record){if(busy||!data)return;picker(record);$('mcp-user-message').hidden=true;$('mcp-user-dialog').showModal();}
  function closeUser(){if(busy)return;$('mcp-user-dialog').close();select(null);}
  function table(id,rows,columns,render){
    const draw=()=>{
      const filtered=window.SamTable?.configure('mcp:'+id,columns,rows,()=>{pages.set(id,0);draw();})||rows;
      const page=Math.min(pages.get(id)||0,Math.max(0,Math.ceil(filtered.length/25)-1));pages.set(id,page);
      $(id).replaceChildren();for(const row of filtered.slice(page*25,(page+1)*25))render(row);
      window.SamTable?.attach($(id).closest('table'),'mcp:'+id);
      $(id+'-empty').hidden=filtered.length>0;
      $(id+'-empty').textContent=rows.length?'No records match these filters. Clear the column filters to see all records.':id==='mcp-users'?'No users have MCP access configured. Add a directory user to get started.':'No access changes recorded.';
      const nav=$(id+'-paging');nav.replaceChildren();
      const label=document.createElement('span');label.textContent=`${filtered.length} records · Page ${page+1} of ${Math.max(1,Math.ceil(filtered.length/25))}`;nav.append(label);
      for(const [text,step,disabled] of [['Previous',-1,page===0],['Next',1,(page+1)*25>=filtered.length]]){
        const button=document.createElement('button');button.type='button';button.className='button button-quiet';button.textContent=text;button.disabled=disabled;button.addEventListener('click',()=>{pages.set(id,page+step);draw();});nav.append(button);
      }
    };draw();
  }
  function picker(record){
    select(record);
    $('mcp-directory').replaceChildren(window.DirectoryPicker.create({label:'Directory user',kind:'user',records:data.directory,selected:record?[record.id]:[],...(data.directory_search?{lookup:(q,ids)=>request('admin?'+new URLSearchParams({kind:'user',q,ids:JSON.stringify(ids),limit:ids.length?200:20}))}:{}),onChange:(ids,records)=>select(records.find(r=>r.id===ids[0]))}));
  }
  function draw(){
    const s=data.service,c=data.configuration;
    approvedClients=[...s.allowed_clients];
    const appLink=r=>window.EntraLinks?.href('application',r.object_id,r.directory_id||r.tenant)||`/objects?${new URLSearchParams({type:'application',id:r.object_id,tenant:r.directory_id||r.tenant})}`;
    const apps=data.applications||[],authApp=apps.find(r=>r.id.toLowerCase()===String(c.audience||'').toLowerCase());
    $('mcp-auth-label').textContent=c.mode==='Entra delegated OAuth'?'Entra delegated authentication':'Authentication application';
    $('mcp-auth-application').replaceChildren();
    if(c.configured){
      const chip=document.createElement('div');chip.className='directory-selection';
      const name=document.createElement(authApp?'a':'span');name.textContent=authApp?.name||c.audience||c.mode;
      if(authApp){name.href=appLink(authApp);name.target='_blank';name.rel='noopener noreferrer';}
      const id=document.createElement('small');id.textContent=c.audience||c.issuer||'';chip.append(name,id);$('mcp-auth-application').append(chip);
    }
    $('mcp-clients').replaceChildren(window.DirectoryPicker.create({label:'Approved OAuth applications',kind:'application',tenant:c.directory_id,records:apps,selected:approvedClients,multiple:true,
      lookup:(q,ids)=>request('admin?'+new URLSearchParams({kind:'application',q,ids:JSON.stringify(ids),limit:20})),
      href:appLink,onChange:ids=>{approvedClients=[...ids];}}));
    $('mcp-service-enabled').checked=s.enabled;$('mcp-token-lifetime').value=String(s.max_token_seconds);
    $('mcp-service-revoke').checked=false;$('mcp-service-reason').value='';
    $('mcp-configuration').textContent=c.configured?'':c.message;
    $('mcp-resource').textContent=c.resource||'Not configured';
    $('mcp-service-status').textContent=s.enabled?'Enabled':'Disabled';
    $('mcp-enabled-count').textContent=data.users.filter(p=>p.enabled).length.toLocaleString();
    $('mcp-client-count').textContent=s.allowed_clients.length.toLocaleString();
    $('mcp-user-add').disabled=busy;
    $('mcp-service-enabled').disabled=!c.configured||busy;
    picker(null);
    const users=data.users.map(p=>({...p,directory:data.directory.find(r=>r.id===p.object_id&&r.tenant===p.directory_id)}));
    table('mcp-users',users,[
      {key:'name',label:'User',get:p=>p.directory?.name||p.object_id},
      {key:'account',label:'Account',get:p=>p.directory?.upn},
      {key:'enabled',label:'MCP access',type:'boolean',get:p=>p.enabled},
      {key:'last',label:'Last authenticated request',get:p=>p.last_used_at},
      {key:'client',label:'Last OAuth client',get:p=>p.last_client},
      {key:'actions',label:'',sortable:false,filterable:false,get:()=>''}
    ],p=>{
      const r=data.directory.find(r=>r.id===p.object_id&&r.tenant===p.directory_id),row=document.createElement('tr');
      cell(row,r?.name||r?.upn||p.object_id);cell(row,r?.upn||'Not in current directory evidence');cell(row,p.enabled?'Enabled':'Disabled');
      cell(row,p.last_used_at?new Date(p.last_used_at).toLocaleString():'Never');cell(row,p.last_client||'—');
      const b=document.createElement('button');b.type='button';b.className='button button-quiet';b.textContent='Manage';b.addEventListener('click',()=>{openUser(r||{id:p.object_id,tenant:p.directory_id});$('mcp-user-enabled').focus();});cell(row,'').append(b);$('mcp-users').append(row);
    });
    table('mcp-history',data.history,[
      {key:'when',label:'When',get:p=>p.occurred_at},{key:'actor',label:'Administrator',get:p=>p.actor},
      {key:'subject',label:'Subject',get:p=>p.subject},{key:'enabled',label:'Access',type:'boolean',get:p=>p.after_policy.enabled},
      {key:'valid',label:'Tokens valid after',get:p=>p.after_policy.tokens_valid_after},{key:'reason',label:'Reason',get:p=>p.reason}
    ],p=>{const row=document.createElement('tr');cell(row,new Date(p.occurred_at).toLocaleString());cell(row,p.actor);cell(row,p.subject);cell(row,p.after_policy.enabled?'Enabled':'Disabled');cell(row,p.after_policy.tokens_valid_after?new Date(p.after_policy.tokens_valid_after).toLocaleString():'—');cell(row,p.reason);$('mcp-history').append(row);});
  }
  async function refresh(){
    if(busy)return false;const token=++sequence;
    try{const next=await request('admin');if(token!==sequence)return false;data=next;draw();message('MCP controls refreshed. Access remains limited by platform permissions and tenant membership.');}
    catch(e){if(token===sequence){data=null;$('mcp-service-save').disabled=true;$('mcp-user-save').disabled=true;$('mcp-user-add').disabled=true;message(e.message,true);}return false;}
    if(data)$('mcp-service-save').disabled=false;return true;
  }
  async function save(path,payload){
    if(busy||!data)return;busy=true;++sequence;$('mcp-service-save').disabled=true;$('mcp-user-save').disabled=true;
    try{await request(path,payload);busy=false;if(await refresh()){if(path==='users')$('mcp-user-dialog').close();message('Saved. Changes apply to subsequent MCP requests. Revocation rejects existing access tokens; disabling also blocks newly issued tokens.');}}
    catch(e){busy=false;$('mcp-service-save').disabled=false;$('mcp-user-save').disabled=!selected;message(e.message,true);}
  }
  function bind(){
    if(!$('mcp-service-form'))return;
    $('mcp-user-add').addEventListener('click',()=>openUser(null));
    $('mcp-user-close').addEventListener('click',closeUser);$('mcp-user-cancel').addEventListener('click',closeUser);
    $('mcp-user-dialog').addEventListener('cancel',event=>{event.preventDefault();closeUser();});
    $('mcp-service-form').addEventListener('submit',event=>{event.preventDefault();if(!data)return;save('service',{enabled:$('mcp-service-enabled').checked,allowed_clients:approvedClients,max_token_seconds:Number($('mcp-token-lifetime').value),version:data.service.version,reason:$('mcp-service-reason').value,revoke:$('mcp-service-revoke').checked});});
    $('mcp-user-form').addEventListener('submit',event=>{event.preventDefault();if(!selected)return;save('users',{directory_id:selected.tenant,object_id:selected.id,enabled:$('mcp-user-enabled').checked,version:policy()?.version||0,reason:$('mcp-user-reason').value,revoke:$('mcp-user-revoke').checked});});
  }
  bind();return Object.freeze({refresh});
})();
