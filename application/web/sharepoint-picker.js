"use strict";
(() => {
  const {el,button,api,dialog,date}=window.SamSetup;
  let token=null,expires=0,config=null;
  const base64=bytes=>btoa(String.fromCharCode(...bytes)).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'');
  const random=()=>base64(crypto.getRandomValues(new Uint8Array(32)));
  async function loadConfig(){return config=await api('/service/api/sharepoint/config');}
  function isConnected(){return Boolean(token&&Date.now()<expires);}
  function headers(){if(!token||Date.now()>=expires)throw Error('Connect to SharePoint again; the session has expired.');return {'X-Sam-SharePoint-Token':token};}
  async function connect(){
    if(!config?.configured)throw Error('SharePoint connection setup is incomplete. Check connection setup before signing in.');
    // Open synchronously in the click handler so popup blockers do not hide sign-in.
    const popup=window.open('about:blank','sam-sharepoint-login','popup,width=600,height=720');if(!popup)throw Error('Allow the SharePoint sign-in popup and try again.');
    try{
      const verifier=random(),state=random(),challenge=base64(new Uint8Array(await crypto.subtle.digest('SHA-256',new TextEncoder().encode(verifier)))),redirect=location.origin+config.redirect_path;
      const auth=new URL(`https://login.microsoftonline.com/${config.tenant_id}/oauth2/v2.0/authorize`);auth.search=new URLSearchParams({client_id:config.client_id,response_type:'code',redirect_uri:redirect,response_mode:'query',scope:config.scopes,code_challenge:challenge,code_challenge_method:'S256',state,login_hint:config.login_hint||''});
      const code=await new Promise((resolve,reject)=>{
        let poll,timer;const cleanup=()=>{window.removeEventListener('message',receive);clearInterval(poll);clearTimeout(timer);};
        const receive=event=>{if(event.origin!==location.origin||event.source!==popup||event.data?.type!=='sam-sharepoint-code'||event.data.state!==state)return;cleanup();event.data.error?reject(Error(event.data.error)):event.data.code?resolve(event.data.code):reject(Error('Microsoft sign-in returned no authorization code.'));};
        window.addEventListener('message',receive);poll=setInterval(()=>{if(popup.closed){cleanup();reject(Error('SharePoint sign-in was closed.'));}},500);timer=setTimeout(()=>{cleanup();reject(Error('SharePoint sign-in timed out.'));},300000);popup.location=auth.href;
      });
      const response=await fetch(`https://login.microsoftonline.com/${config.tenant_id}/oauth2/v2.0/token`,{method:'POST',headers:{'Content-Type':'application/x-www-form-urlencoded'},body:new URLSearchParams({client_id:config.client_id,grant_type:'authorization_code',code,redirect_uri:redirect,code_verifier:verifier,scope:config.scopes})});
      const data=await response.json();if(!response.ok||!data.access_token)throw Error(data.error_description||'SharePoint sign-in failed.');token=data.access_token;expires=Date.now()+Math.max(0,Number(data.expires_in)-60)*1000;
    }finally{popup.close();}
  }
  function disconnect(){token=null;expires=0;}
  async function browse(input){return api('/service/api/sharepoint/browse',input,headers());}
  function pick(onSelect,savedLocation=''){
    headers();const {d,body}=dialog('Choose portfolio workbook'),form=el('form',undefined,'setup-actions'),query=el('input'),search=button('Find site or workbook'),crumbs=el('nav',undefined,'picker-breadcrumbs'),message=el('p'),list=el('ul',undefined,'setup-file-list'),next=button('Load more');
    query.type='search';query.placeholder='Site name, site URL or full XLSX workbook URL';query.setAttribute('aria-label','SharePoint site name or workbook URL');query.required=true;search.type='submit';form.append(query,search);crumbs.setAttribute('aria-label','SharePoint location');message.setAttribute('role','status');next.hidden=true;body.append(form,crumbs,message,list,next);
    let current=null,trail=[],generation=0,loading=false;
    function breadcrumbs(){crumbs.replaceChildren(button('Sites',()=>{trail=[];list.replaceChildren();next.hidden=true;crumbs.replaceChildren();query.focus();}));trail.forEach((entry,i)=>crumbs.append(button(entry.label,()=>{trail=trail.slice(0,i+1);load(entry.input);})));}
    async function load(input,append=false){
      const version=++generation;loading=true;search.disabled=next.disabled=true;message.textContent='Reading SharePoint…';if(!append){list.replaceChildren();next.hidden=true;}
      try{const data=await browse(input);if(!d.open||version!==generation)return;current={...input,next:undefined};if(!append)list.replaceChildren();breadcrumbs();
        for(const item of data.items){const li=el('li'),label=item.displayName||item.name||item.id;
          const open=button(label,()=>{
            if(item.file&&/\.xlsx$/i.test(item.name)&&(item.drive_id||input.drive)){onSelect({...item,drive_id:item.drive_id||input.drive,item_id:item.id});d.close();}
            else if(['sites','site'].includes(input.action)){const target={action:'drives',site:item.id};trail=[{label,input:target}];load(target);}
            else if(input.action==='drives'){const target={action:'children',drive:item.id};trail.push({label,input:target});load(target);}
            else if(item.folder){const target={action:'children',drive:input.drive,item:item.id};trail.push({label,input:target});load(target);}
          });
          if(input.action==='children'&&!item.folder&&!(item.file&&/\.xlsx$/i.test(item.name)))open.disabled=true;
          li.append(open);if(item.modified_at)li.append(el('small',` · Updated ${date(item.modified_at)}`));list.append(li);
        }message.textContent=data.items.length?'Select a site, library, folder or XLSX workbook.':'No accessible items found.';next.hidden=!data.next;next.onclick=()=>load({...current,next:data.next},true);
      }catch(error){message.textContent=error.message;}finally{if(version===generation){loading=false;search.disabled=next.disabled=false;}}
    }
    form.onsubmit=event=>{event.preventDefault();if(loading)return;trail=[];const value=query.value.trim();load(/^https:\/\//i.test(value)?{action:'site',site:value}:{action:'sites',query:value});};query.value=savedLocation;query.focus();if(savedLocation)load({action:'site',site:savedLocation});
  }
  window.SamSharePoint={connect,disconnect,headers,pick,browse,loadConfig,isConnected};
})();
