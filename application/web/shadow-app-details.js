"use strict";
window.SamShadowDetails = (() => {
  const list=v=>Array.isArray(v)?v:[], text=v=>v===null||v===undefined||v===''?'Unknown':String(v);
  const el=(tag,value,cls)=>{const n=document.createElement(tag);if(value!==undefined)n.textContent=value;if(cls)n.className=cls;return n;};
  const button=(label,fn)=>{const b=el('button',label,'button button-quiet');b.type='button';b.onclick=fn;return b;};
  const link=(label,path,query)=>{const a=el('a',label);a.href=path+'?'+new URLSearchParams({...query,workspace:window.samTenant||'DSUS'});return a;};
  async function api(path,body){const r=await fetch(path,{headers:{Accept:'application/json',...(body?{'Content-Type':'application/json','X-Requested-With':'software-asset-manager'}:{})},...(body?{method:'PUT',body:JSON.stringify(body)}:{})});const data=await r.json();if(!r.ok)throw Error(data.error||data.message||`Request failed (${r.status})`);return data;}
  let sequence=0;
  function open(app,context){
    const ticket=++sequence,body=document.querySelector('#evidence-body'),dialog=document.querySelector('#evidence-dialog');
    body.replaceChildren();document.querySelector('#evidence-title').textContent=app.name;
    const tabs=el('div',undefined,'portfolio-tabs'),details=el('section',undefined,'shadow-details-panel'),people=el('section',undefined,'shadow-details-panel');
    tabs.setAttribute('role','tablist');tabs.setAttribute('aria-label','Application details');
    const panes=[details,people],buttons=['Details','People'].map((label,i)=>{const b=button(label,()=>select(i));b.className='portfolio-tab';b.id=`shadow-detail-tab-${i}`;b.setAttribute('role','tab');b.setAttribute('aria-controls',`shadow-detail-panel-${i}`);panes[i].id=`shadow-detail-panel-${i}`;panes[i].setAttribute('role','tabpanel');panes[i].setAttribute('aria-labelledby',b.id);panes[i].tabIndex=0;return b;});
    function select(index){panes.forEach((p,i)=>{p.hidden=i!==index;buttons[i].setAttribute('aria-selected',i===index);buttons[i].tabIndex=i===index?0:-1;});}
    tabs.append(...buttons);tabs.addEventListener('keydown',e=>{const i=buttons.indexOf(e.target);if(i<0||!['ArrowLeft','ArrowRight','Home','End'].includes(e.key))return;e.preventDefault();const next=e.key==='Home'?0:e.key==='End'?1:1-i;select(next);buttons[next].focus();});
    body.append(tabs,details,people);select(0);
    const summary=el('dl',undefined,'shadow-detail-summary');
    for(const [label,value] of [['Domains',list(app.domains).join(', ')],['Category',list(app.categories).join(', ')||app.category],['Defender risk score',`${text(app.risk_score)} / 10 (10 safest)`],['User evidence',app.evidence_status||context.status],['Inventory',app.inventory_category],['Entra connection',app.entra_match]])summary.append(el('dt',label),el('dd',text(value)));
    details.append(context.badges(app),summary,el('p',app.inventory_basis||'','shadow-note'));
    details.append(el('p','SVR references are authoritative for security approval within their product and lifecycle scope. Implemented SSO is authoritative for deployment. Domain and name matches are candidates until reviewed.','shadow-note'));
    const related=el('section',undefined,'shadow-detail-card');related.append(el('h3','Application relationships'));
    const existing=el('div');related.append(existing);details.append(related);
    function showLinks(){existing.replaceChildren();for(const a of list(app.portfolio_applications))existing.append(link(`${a.name} · Portfolio (${a.basis})`,'/',{asset:a.id}),el('br'));for(const a of [...list(app.entra_applications),...list(app.catalog_candidates)])existing.append(link(`${a.name} · Open Entra evidence${a.basis?' ('+a.basis+')':''}`,'/it',{service_principal:a.id,tenant:context.tenant}),el('br'));}showLinks();
    const editor=el('div');related.append(editor);editor.append(el('p','Loading reviewed relationships…','shadow-note'));
    // The open token prevents an old request replacing another app or sync popup.
    const alive=()=>ticket===sequence&&Array.from(body.children).includes(tabs)&&document.querySelector('#evidence-title').textContent===app.name;
    async function loadLinks(){
      try{const data=await api('/api/shadow-ai/relationships?'+new URLSearchParams({app_id:app.id,choices:'true'}));if(!alive())return;renderEditor(data);}
      catch(e){if(alive())editor.replaceChildren(el('p',`Relationships unavailable: ${e.message}`,'form-error'),button('Retry relationships',loadLinks));}
    }
    function renderEditor(data){
      editor.replaceChildren();const saved=list(data.records)[0]||data.unsaved;if(!saved){editor.append(el('p','Relationship version unavailable. Refresh to retry.','form-error'));return;}
      editor.append(el('p',`${saved.mode} · Version ${saved.version}${saved.updated_by?' · '+saved.updated_by:''}`,'shadow-note'));
      const options=data.choices||{},selected={applications:new Set(list(saved.service_principal_ids)),assets:new Set(list(saved.asset_ids))};
      app.automatic_entra_applications??=app.entra_applications;app.automatic_portfolio_applications??=app.portfolio_applications;
      if(saved.mode==='Reviewed'){
        app.entra_applications=list(saved.service_principal_ids).map(id=>({...list(options.applications).find(a=>a.id===id),id,name:list(options.applications).find(a=>a.id===id)?.name||`Missing record ${id}`,basis:'Reviewed link'}));
        app.portfolio_applications=list(saved.asset_ids).map(id=>({...list(options.assets).find(a=>a.id===id),id,name:list(options.assets).find(a=>a.id===id)?.name||`Missing record ${id}`,basis:'Reviewed link'}));
      }else{app.entra_applications=app.automatic_entra_applications;app.portfolio_applications=app.automatic_portfolio_applications;}
      showLinks();
      const form=el('form',undefined,'shadow-link-form'),fields=[];
      const mode=el('select');for(const value of ['Reviewed','Automatic']){const o=el('option',value==='Reviewed'?'Reviewed links':'Automatic matching (reset)');o.value=value;mode.append(o);}mode.value='Reviewed';
      const modeLabel=el('label','Matching mode');modeLabel.append(mode);form.append(modeLabel);fields.push(mode);
      for(const [key,label] of [['applications','Entra applications'],['assets','Asset records']]){
        const section=el('fieldset'),legend=el('legend',label),search=el('input'),selectedHost=el('div',undefined,'shadow-selected-links'),results=el('div',undefined,'shadow-match-results');search.type='search';search.placeholder='Search by name or ID';search.setAttribute('aria-label',`Search ${label}`);fields.push(search);section.append(legend,search,selectedHost,results);form.append(section);
        const candidates=new Set((key==='applications'?[...list(app.automatic_entra_applications||app.entra_applications),...list(app.catalog_candidates)]:list(app.automatic_portfolio_applications||app.portfolio_applications)).map(a=>a.id));
        let lookupTicket=0,lookupTimer,remoteRows=[],more=false;
        const merge=rows=>{const known=new Map(list(options[key]).map(r=>[r.id,r]));for(const row of rows)known.set(row.id,row);options[key]=[...known.values()];};
        if(options.remote)merge(key==='applications'?[...list(app.automatic_entra_applications),...list(app.catalog_candidates)]:list(app.automatic_portfolio_applications));
        async function lookup(){const query=search.value.trim(),n=++lookupTicket;
          if(query.length===1){results.replaceChildren(el('p','Enter at least two characters.','shadow-note'));return;}
          results.replaceChildren(el('p','Searching catalog…','shadow-note'));
          try{const response=await api('/api/shadow-ai/relationships?'+new URLSearchParams({kind:key==='applications'?'application':'asset',q:query,limit:20}));if(!alive()||n!==lookupTicket)return;remoteRows=list(response.records);more=!!response.has_more;merge(remoteRows);draw();}
          catch(error){if(alive()&&n===lookupTicket)results.replaceChildren(el('p',`Catalog unavailable: ${error.message}`,'form-error'));}
        }
        function draw(){
          selectedHost.replaceChildren();for(const id of selected[key]){const record=list(options[key]).find(r=>r.id===id),row=el('div',undefined,'shadow-selected-link');row.append(el('span',record?`${record.name}${record.business_unit?' · '+record.business_unit:''}`:`Missing record · ${id}`));const remove=button('Remove',()=>{selected[key].delete(id);draw();});remove.disabled=!data.can_write;row.append(remove);selectedHost.append(row);}
          const q=search.value.trim().toLowerCase(),pool=options.remote?[...new Map([...remoteRows,...(!q?list(options[key]).filter(r=>candidates.has(r.id)):[])].map(r=>[r.id,r])).values()]:list(options[key]),matches=pool.filter(r=>!selected[key].has(r.id)&&(!q||[r.name,r.id,r.app_id,r.business_unit].join(' ').toLowerCase().includes(q))).sort((a,b)=>Number(candidates.has(b.id))-Number(candidates.has(a.id))||String(a.name).localeCompare(String(b.name)));
          results.replaceChildren(el('p',`${matches.length} choices${more||matches.length>20?' · Search to narrow':''}`,'shadow-note'));
          for(const r of matches.slice(0,20)){const row=el('div',undefined,'shadow-match-choice');const add=button('Add',()=>{selected[key].add(r.id);draw();});add.disabled=!data.can_write||mode.value==='Automatic';row.append(el('span',`${r.name}${r.business_unit?' · '+r.business_unit:''}${candidates.has(r.id)?' · Candidate':''}`),el('small',r.id),add);results.append(row);}
        }
        search.addEventListener('input',()=>{if(!options.remote){draw();return;}lookupTicket++;clearTimeout(lookupTimer);lookupTimer=setTimeout(lookup,200);});mode.addEventListener('change',draw);draw();if(options.remote)lookup();
      }
      const reason=el('textarea'),evidence=el('input');reason.required=evidence.required=true;reason.maxLength=evidence.maxLength=4000;
      for(const [label,input] of [['Reason for this review',reason],['Evidence reference',evidence]]){const l=el('label',label);l.append(input);form.append(l);fields.push(input);}
      const status=el('p',undefined,'shadow-note');status.setAttribute('role','status');
      const save=button('Save relationships',()=>form.requestSubmit());save.type='submit';save.onclick=null;save.className='button button-primary';save.disabled=!data.can_write;
      form.append(el('p','Saving replaces both lists. Empty reviewed lists record no match. Automatic resets both lists and restores candidates.','shadow-note'),status,save,button('Reload saved relationships',loadLinks));
      if(!data.can_write){form.append(el('p','Read only. An administrator can grant Portfolio write with Portfolio read and Evidence read.','shadow-note'));fields.forEach(f=>f.disabled=true);}
      form.addEventListener('submit',async e=>{e.preventDefault();if(save.disabled)return;save.disabled=true;status.textContent='Saving…';
        try{const updated=await api('/api/shadow-ai/relationships',{app_id:app.id,version:saved.version,mode:mode.value,service_principal_ids:mode.value==='Automatic'?[]:[...selected.applications],asset_ids:mode.value==='Automatic'?[]:[...selected.assets],reason:reason.value,evidence:evidence.value});if(!alive())return;
          app.automatic_entra_applications??=app.entra_applications;app.automatic_portfolio_applications??=app.portfolio_applications;
          app.entra_applications=updated.mode==='Automatic'?app.automatic_entra_applications:list(updated.service_principal_ids).map(id=>({...list(options.applications).find(a=>a.id===id),id,basis:'Reviewed link'}));
          app.portfolio_applications=updated.mode==='Automatic'?app.automatic_portfolio_applications:list(updated.asset_ids).map(id=>({...list(options.assets).find(a=>a.id===id),id,basis:'Reviewed link'}));showLinks();
          renderEditor({...data,records:[updated],history:[{at:updated.updated_at,actor:updated.updated_by,after_data:updated},...list(data.history)]});editor.prepend(el('p','Relationships saved. Refresh evidence to update report classifications.','notice'));context.onSaved?.(updated,options);}
        catch(error){if(alive()){status.textContent=error.message;save.disabled=false;}}
      });editor.append(form);
      if(saved.reason)editor.append(el('p',`Last review: ${saved.reason} · ${saved.evidence}`,'shadow-note'));
      const history=el('details');history.append(el('summary','Relationship history'));for(const h of list(data.history))history.append(el('p',`${h.at} · ${h.actor} · ${h.after_data?.mode} · ${h.after_data?.reason} · ${h.after_data?.evidence}`));editor.append(history);
    }
    loadLinks();
    const peopleRows=list(context.people),search=el('input'),gridHost=el('div'),endpoint=el('div');search.type='search';search.placeholder='Search people, department, manager, or identity';search.setAttribute('aria-label','Search application people');people.append(el('p','People observed in the current report scope. Device associations do not identify a confirmed actor; authentication retains its collected correlation basis.','shadow-note'),search,gridHost,endpoint);let page=1;
    function drawPeople(){
      const columns=[{key:'name',label:'Person',get:r=>r.organization?.display_name||r.reported_identity},{key:'identity',label:'Identity',get:r=>r.organization?.upn||r.reported_identity},{key:'match',label:'Match basis',get:r=>r.identity_match},{key:'business',label:'Business line',get:r=>r.organization?.business_unit},{key:'department',label:'Department / cost center',get:r=>r.organization?.department||r.organization?.cost_center},{key:'manager',label:'Manager',get:r=>r.organization?.manager},{key:'signins',label:'Sign-ins',type:'number',get:r=>r.authentication?.events},{key:'endpoint',label:'Endpoint observations',type:'number',get:r=>list(r.endpoint).reduce((sum,e)=>sum+(e.ObservationCount??1),0)}];
      const q=search.value.toLowerCase(),filtered=peopleRows.filter(r=>!q||columns.some(c=>text(c.get(r)).toLowerCase().includes(q))),key=`shadow:people:${window.samTenant||'DSUS'}:${app.id}`;
      const rows=window.SamTable.configure(key,columns,filtered,()=>{page=1;drawPeople();});const pages=Math.max(1,Math.ceil(rows.length/25));page=Math.min(page,pages);
      gridHost.replaceChildren(el('p',`${rows.length} people / identity observations`,'shadow-note'));const wrap=el('div',undefined,'table-scroll'),table=el('table',undefined,'shadow-table');table.setAttribute('data-table-manual','');const head=el('thead'),tr=el('tr');for(const c of columns)tr.append(el('th',c.label));tr.append(el('th','Evidence'));head.append(tr);table.append(head);const tbody=el('tbody');
      for(const r of rows.slice((page-1)*25,page*25)){const row=el('tr');for(const c of columns){const cell=el('td',text(c.get(r)));if(c.key==='name'&&r.organization?.user_id)cell.replaceChildren(link(text(c.get(r)),'/objects',{type:'user',id:r.organization.user_id,tenant:context.tenant,tab:'applications'}));if(c.key==='signins'&&r.authentication)cell.append(el('small',`${r.authentication.successful} successful · ${r.authentication.basis}${r.authentication.candidate?' (candidate association)':''} · Last: ${text(r.authentication.last_seen)}`));row.append(cell);}const evidence=el('td');if(r.organization?.user_id)evidence.append(link('Open user Applications','/objects',{type:'user',id:r.organization.user_id,tenant:context.tenant,tab:'applications'}));if(r.device_association)evidence.append(el('small','Device association; actor unconfirmed'));if(list(r.endpoint).length)evidence.append(button('View endpoint evidence',()=>context.endpointDetails(r,endpoint)));row.append(evidence);tbody.append(row);}
      table.append(tbody);wrap.append(table);gridHost.append(wrap);window.SamTable.attach(table,key);
      if(!rows.length)gridHost.append(el('p','No people in this evidence scope.','shadow-empty'));
      const pager=el('nav',undefined,'shadow-pager'),previous=button('Previous people',()=>{page--;drawPeople();}),next=button('Next people',()=>{page++;drawPeople();});previous.disabled=page===1;next.disabled=page===pages;pager.setAttribute('aria-label','Application people pages');pager.append(previous,el('span',`Page ${page} of ${pages}`),next);gridHost.append(pager);
    }
    search.addEventListener('input',()=>{page=1;drawPeople();});drawPeople();
    for(const stream of list(app.streams)){const source=el('details',undefined,'shadow-evidence');source.append(el('summary',`Cloud Apps source · ${stream.StreamName||stream.StreamId}`),el('pre',JSON.stringify({...stream,Users:undefined},null,2)));details.append(source);}
    if(!dialog.open)dialog.showModal();
  }
  return {open};
})();
