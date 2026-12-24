"use strict";
(() => {
  const list=document.querySelector('#tenant-list'), message=document.querySelector('#tenant-message');
  if(!list)return;
  let loading=false, saving=false;
  const dialog=document.querySelector('#tenant-dialog'), form=document.querySelector('#tenant-create');
  function node(tag,text,cls){const e=document.createElement(tag);e.textContent=text;if(cls)e.className=cls;return e;}
  async function api(path,body,background=false){const r=await fetch(path,{samBackground:background===true,samForeground:background!==true,method:body===undefined?'GET':'POST',headers:{'Content-Type':'application/json','x-requested-with':'software-asset-manager'},body:body===undefined?undefined:JSON.stringify(body)});const v=await r.json();if(!r.ok)throw Error(v.error||'Request failed');return v;}
  async function action(button,work){button.disabled=true;try{message.textContent='Working…';await work();message.textContent='Saved. Status refreshed.';await refresh();}catch(e){message.textContent=e.message;}finally{button.disabled=false;}}
  function button(label,work,disabled=false){const b=node('button',label,'button button-quiet');b.type='button';b.disabled=disabled;b.onclick=()=>action(b,work);return b;}
  async function refresh(background=false){
    if(loading)return;loading=true;
    try {const data=await api('/api/tenants',undefined,background);list.replaceChildren();
    for(const t of data.tenants){
      const card=node('section','','card tenant-card'),base=`/api/tenants/${encodeURIComponent(t.code)}`;
      card.append(node('h2',`${t.name} · ${t.code}`),node('p',`Storage: ${t.status}`));
      const controls=node('div','','access-controls');card.append(controls);
      if(t.status==='Failed'||t.status==='Provisioning'){controls.append(button('Retry storage provisioning',()=>api(`${base}/provision`,{})));list.append(card);continue;}
      if(t.status!=='Ready'){list.append(card);continue;}
      const status=await api(`/service/api/tenants/${encodeURIComponent(t.code)}/delta`,undefined,background);
      const running=status.runs?.some(r=>['Queued','Running'].includes(r.status));
      const latest=status.runs?.[0];
      const collector=node('a','Open Collection Service','button button-primary');collector.href=`/service?tenant=${encodeURIComponent(t.code)}`;controls.append(collector);
      card.append(node('p',`Collector: ${status.readiness?.can_collect ? 'Ready' : 'Validation required'} · ${status.readiness?.connectivity?.status || 'Not tested'}`));
      const view=node('a','View tenant reports','button button-quiet');view.href=`/?workspace=${encodeURIComponent(t.code)}`;view.dataset.tenantSwitch='true';controls.append(view);
      const integration=node('a','Open integration','button button-quiet');integration.href=`/integration?tenant=${encodeURIComponent(t.code)}`;controls.append(integration);
      controls.append(button('Disable tenant',async()=>{if(confirm(`Disable ${t.code}? Its data will be retained.`))await api(`${base}/disable`,{});},running));
      if(latest)card.append(node('p',`${latest.status} · ${latest.source_id||''} · ${latest.stage} · ${latest.processed}/${latest.total} · ${latest.message}`));
      else card.append(node('p','No ingestion has run. Source collection and portfolio creation are separate steps.'));
      card.append(node('p','Configure shaping, validate connectivity and inspect source counts, run events and changes in Collection Service.'));
      const details=node('details');details.append(node('summary','Tenant membership'));
      for(const m of t.members||[]){const line=node('p',`${m.email} · ${m.role} `);line.append(button('Revoke',()=>api(`${base}/members`,{email:m.email,role:null})));details.append(line);}
      const form=node('form','','access-controls');const email=node('input');email.type='email';email.required=true;email.placeholder='User email';email.setAttribute('aria-label','Member email');const role=node('select');role.setAttribute('aria-label','Tenant role');for(const v of ['viewer','editor']){const o=node('option',v);o.value=v;role.append(o);}const save=node('button','Save member','button button-quiet');form.append(email,role,save);form.onsubmit=e=>{e.preventDefault();action(save,()=>api(`${base}/members`,{email:email.value,role:role.value}));};details.append(form);card.append(details);list.append(card);
    }
    }finally{loading=false;}
  }
  const createError=document.querySelector('#tenant-create-error');
  const close=()=>{if(saving)return;dialog.close();document.querySelector('#tenant-add').focus();};
  document.querySelector('#tenant-add').onclick=()=>{form.reset();createError.hidden=true;dialog.showModal();form.querySelector('input').focus();};
  document.querySelector('#tenant-close').onclick=close;
  document.querySelector('#tenant-cancel').onclick=close;
  dialog.addEventListener('cancel',event=>{event.preventDefault();close();});
  form.onsubmit=async event=>{event.preventDefault();if(saving)return;saving=true;createError.hidden=true;
    const buttons=[document.querySelector('#tenant-save'),document.querySelector('#tenant-cancel'),document.querySelector('#tenant-close')];buttons.forEach(b=>b.disabled=true);
    try{await api('/api/tenants',Object.fromEntries(new FormData(form)));saving=false;close();message.textContent='Tenant created. Open Collection Service to validate connectivity.';await window.SamTenants.refresh();}
    catch(error){createError.textContent=error.message;createError.hidden=false;}
    finally{saving=false;buttons.forEach(b=>b.disabled=false);}
  };
  window.SamTenants={refresh:()=>refresh().catch(error=>message.textContent=error.message)};
  setInterval(()=>{if(!document.hidden && !document.querySelector('#tenants-panel').hidden && !dialog.open && !document.querySelector('input:focus,select:focus'))window.SamTenants.refresh(true);},10000);
})();
