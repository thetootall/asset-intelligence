"use strict";
window.AssetWorkspace=(()=>{
  function mount(root,key){
    const storageKey=window.samTenant && window.samTenant!=='DSUS'?window.samTenant+':'+key:key;
    const cards=[...root.children].filter(e=>e.dataset.panelId),defaults=cards.map(c=>c.dataset.panelId);let dragging=null;
    const storage=()=>{try{return JSON.parse(localStorage.getItem(storageKey)||'[]');}catch{return [];}};
    const announce=document.createElement('p');announce.className='sr-only';announce.setAttribute('aria-live','polite');root.append(announce);
    const save=()=>{try{localStorage.setItem(storageKey,JSON.stringify([...root.children].filter(e=>e.dataset.panelId).map(c=>c.dataset.panelId)));}catch{} };
    const arrange=ids=>{for(const id of [...new Set([...ids,...defaults])]){const card=cards.find(c=>c.dataset.panelId===id);if(card)root.append(card);}};
    const saved=storage();arrange(Array.isArray(saved)?saved:[]);
    function move(card,delta){const ordered=[...root.children].filter(e=>e.dataset.panelId),i=ordered.indexOf(card),to=i+delta;if(to<0||to>=ordered.length)return;root.insertBefore(card,delta<0?ordered[to]:ordered[to].nextSibling);save();announce.textContent=`${card.dataset.panelTitle} moved ${delta<0?'earlier':'later'}.`;}
    for(const card of cards){
      const head=document.createElement('div');head.className='asset-panel-tools';
      const handle=document.createElement('button');handle.type='button';handle.className='text-button panel-drag';handle.draggable=true;handle.textContent='⠿';handle.setAttribute('aria-label',`Drag ${card.dataset.panelTitle}; use arrow keys to move`);handle.title='Drag section, or use arrow keys';
      handle.addEventListener('dragstart',e=>{dragging=card;card.classList.add('is-dragging');e.dataTransfer.effectAllowed='move';e.dataTransfer.setData('text/plain',card.dataset.panelId);});
      handle.addEventListener('dragend',()=>{dragging=null;card.classList.remove('is-dragging');});
      handle.addEventListener('keydown',e=>{if(['ArrowUp','ArrowDown','ArrowLeft','ArrowRight'].includes(e.key)){e.preventDefault();move(card,['ArrowUp','ArrowLeft'].includes(e.key)?-1:1);handle.focus();}});
      card.addEventListener('dragover',e=>{if(dragging&&dragging!==card){e.preventDefault();e.dataTransfer.dropEffect='move';}});
      card.addEventListener('drop',e=>{if(!dragging||dragging===card)return;e.preventDefault();root.insertBefore(dragging,card);dragging.classList.remove('is-dragging');announce.textContent=`${dragging.dataset.panelTitle} moved before ${card.dataset.panelTitle}.`;dragging=null;save();});
      head.append(handle);
      for(const [text,delta] of [['↑',-1],['↓',1]]){const b=document.createElement('button');b.type='button';b.className='text-button';b.textContent=text;b.setAttribute('aria-label',`Move ${card.dataset.panelTitle} ${delta<0?'earlier':'later'}`);b.addEventListener('click',()=>move(card,delta));head.append(b);}
      card.prepend(head);
    }
    return {reset(){arrange(defaults);save();announce.textContent='Default section layout restored.';}};
  }
  return {mount};
})();
