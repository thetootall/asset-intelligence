"use strict";
// Shared type-ahead for directory identities. Selecting is distinct from saving.
window.DirectoryPicker = (() => {
  let sequence=0;
  function create({label,kind,tenant,records=[],lookup,selected=[],multiple=false,onChange,href}) {
    const make=(tag,cls,text)=>{const e=document.createElement(tag);e.className=cls||"";if(text!==undefined)e.textContent=text;return e;};
    const wrap=make("div","form-field full directory-picker"),chips=make("div","directory-selections"),search=make("input"),results=make("div","directory-results"),hint=make("p","section-hint");
    const ident=`directory-picker-${++sequence}`;
    search.type="search";search.autocomplete="off";search.id=ident;
    search.placeholder=`Type at least 2 characters to find ${kind === "application" ? "an app" : kind === "asset" ? "an asset" : kind === "group" ? "a group" : kind === "cost_center" ? "a cost center" : "a user"}`;
    search.setAttribute("role","combobox");search.setAttribute("aria-autocomplete","list");search.setAttribute("aria-controls",`${ident}-results`);search.setAttribute("aria-describedby",`${ident}-hint`);
    results.id=`${ident}-results`;results.setAttribute("role","listbox");results.setAttribute("aria-label",`${label} results`);hint.id=`${ident}-hint`;hint.setAttribute("aria-live","polite");
    const title=make("label","",label);title.htmlFor=ident;
    const choices=records.filter(r=>r.kind===kind&&(!tenant||r.tenant.toLowerCase()===tenant.toLowerCase()));
    let ids=[...selected],shown=[],active=-1,epoch=0,timer,remoteRows=null,remoteMore=false;
    const close=()=>{epoch++;clearTimeout(timer);results.hidden=true;search.setAttribute("aria-expanded","false");search.removeAttribute("aria-activedescendant");active=-1;};
    const remember=rows=>{for(const row of rows){const i=choices.findIndex(v=>v.id===row.id);if(i<0)choices.push(row);else choices[i]=row;}};
    const choose=record=>{ids=multiple?[...new Set([...ids,record.id])]:[record.id];if(!multiple)search.value="";drawChips();close();hint.textContent="Selection updated. Save the form to keep it.";onChange([...ids],choices);search.focus();if(multiple)drawResults();};
    function drawChips() {
      chips.replaceChildren();
      for(const id of ids) {
        const r=choices.find(v=>v.id===id),chip=make("div","directory-selection");
        const name=make(r&&kind!=="cost_center"?"a":"span","",r?.name||r?.upn||id);
        if(r&&kind!=="cost_center"){name.href=href?href(r):kind==="asset"?`/?${new URLSearchParams({asset:r.id,workspace:r.tenant})}`:window.EntraLinks?.href(kind,r.id,r.directory_id||r.tenant)||`/objects?${new URLSearchParams({type:kind,id:r.id,tenant:r.directory_id||r.tenant})}`;name.target="_blank";name.rel="noopener noreferrer";}
        const detail=make("small","",r?(r.upn||r.mail||r.id):"Missing from current catalog");
        const remove=make("button","text-button","Remove");remove.type="button";remove.setAttribute("aria-label",`Remove ${r?.name||id}`);
        remove.addEventListener("click",()=>{ids=ids.filter(v=>v!==id);drawChips();close();onChange([...ids],choices);});
        chip.append(name,detail,remove);chips.append(chip);
      }
    }
    function highlight() {
      [...results.children].forEach((option,i)=>option.setAttribute("aria-selected",String(i===active)));
      if(active>=0){search.setAttribute("aria-activedescendant",`${ident}-option-${active}`);results.children[active].scrollIntoView?.({block:"nearest"});}
    }
    function drawResults(remote=false) {
      const q=search.value.trim().toLocaleLowerCase();results.replaceChildren();active=-1;search.removeAttribute("aria-activedescendant");
      if(q.length<2){close();hint.textContent=(multiple?`${ids.length} selected. `:"")+"Type at least 2 characters. Search by name, email or object ID.";return;}
      if(lookup&&!remote){close();const ticket=++epoch;hint.textContent="Searching…";timer=setTimeout(async()=>{try{const result=await lookup(q,[]);if(ticket!==epoch)return;remoteRows=result.records||[];remoteMore=!!result.has_more;remember(remoteRows);drawResults(true);}catch(error){if(ticket===epoch){close();hint.textContent=`Search unavailable. ${error.message}`;}}},200);return;}
      const matching=lookup?(remoteRows||[]):choices.filter(r=>[r.name,r.upn,r.mail,r.app_id,r.id].some(v=>String(v||"").toLocaleLowerCase().includes(q)));
      const filtered=matching.filter(r=>!ids.includes(r.id));
      shown=filtered.slice(0,20);
      for(const [i,r] of shown.entries()) {
        const option=make("div","directory-option");option.id=`${ident}-option-${i}`;option.setAttribute("role","option");option.setAttribute("aria-selected","false");
        option.append(make("strong","",r.name||r.upn||r.id),make("small","",`${r.upn||r.mail||r.id}${!tenant?` · ${r.tenant}`:""}`));
        option.addEventListener("pointerdown",e=>e.preventDefault());option.addEventListener("mousedown",e=>e.preventDefault());option.addEventListener("click",()=>choose(r));results.append(option);
      }
      results.hidden=!shown.length;search.setAttribute("aria-expanded",String(!!shown.length));
      hint.textContent=(multiple?`${ids.length} selected. `:"")+(filtered.length?`${filtered.length}${remoteMore?"+":""} matches${filtered.length>20||remoteMore?" · showing 20; keep typing to narrow results":""}. Use ↑ ↓ and Enter, or click a result.`:matching.length?"All matching records are selected. Type another name to add more.":"No matching directory records.");
    }
    search.addEventListener("input",()=>drawResults());search.addEventListener("focus",()=>drawResults());search.addEventListener("blur",close);
    search.addEventListener("keydown",e=>{
      if(e.key==="Escape"){e.preventDefault();e.stopPropagation();close();}
      else if(["ArrowDown","ArrowUp"].includes(e.key)){e.preventDefault();if(results.hidden)drawResults();if(shown.length&&!results.hidden){active=active<0?(e.key==="ArrowDown"?0:shown.length-1):(active+(e.key==="ArrowDown"?1:shown.length-1))%shown.length;highlight();}}
      else if(e.key==="Enter"){e.preventDefault();if(!results.hidden&&active>=0)choose(shown[active]);}
    });
    wrap.append(title,chips,search,results,hint);drawChips();drawResults();
    if(lookup&&ids.length){lookup("",ids).then(result=>{remember(result.records||[]);drawChips();}).catch(error=>{hint.textContent=`Selected identities unavailable. ${error.message}`;});}
    return wrap;
  }
  return Object.freeze({create});
})();
