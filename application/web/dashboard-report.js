"use strict";
(() => {
  const clean=value=>String(value??'').replace(/[\x00-\x08\x0b\x0c\x0e-\x1f]/g,'');
  function filename(name,period,extension='pdf',suffix=''){
    const part=value=>clean(value).normalize('NFKC').replace(/[<>:"/\\|?*]/g,'-').replace(/\s+/g,' ').trim().replace(/[. ]+$/,'').slice(0,100);
    return [part(name)||'Report',part(period)||'Latest',part(suffix)].filter(Boolean).join(' - ')+'.'+extension;
  }
  function theme(host){const style=getComputedStyle(host),color=(key,fallback)=>{const v=style.getPropertyValue(key).trim();return /^#[0-9a-f]{6}$/i.test(v)?v:fallback;};return {accent:color('--dashboard-accent','#ff7514'),text:color('--text','#1f1d1a'),muted:color('--muted','#5c5c5c'),heading:color('--dashboard-heading','#1f1d1a')};}
  function chart(node){
    if(!node)return null;const copy=node.cloneNode(true),original=[node,...node.querySelectorAll('*')],cloned=[copy,...copy.querySelectorAll('*')];
    original.forEach((n,i)=>{const c=cloned[i],style=getComputedStyle(n);for(const key of ['fill','stroke','stroke-width','fill-opacity','stroke-opacity','opacity','font-size','font-weight','text-anchor']){const v=style.getPropertyValue(key);if(v)c.setAttribute(key,v);}if(n.tagName.toLowerCase()==='text')c.setAttribute('font-family','Roboto');c.removeAttribute('class');c.removeAttribute('style');});
    for(const n of copy.querySelectorAll('title,desc,script,foreignObject,image,use'))n.remove();
    copy.setAttribute('xmlns','http://www.w3.org/2000/svg');const box=(copy.getAttribute('viewBox')||'0 0 920 380').split(/[ ,]+/).map(Number);copy.setAttribute('width',box[2]);copy.setAttribute('height',box[3]);return new XMLSerializer().serializeToString(copy);
  }
  function build(model,{logos=[]}={}){
    const t={accent:'#ff7514',text:'#1f1d1a',muted:'#5c5c5c',heading:'#1f1d1a',...model.theme},width=523.28;
    const heading=text=>({text:clean(text),style:'section',margin:[0,15,0,7],headlineLevel:1});
    const table=(headings,rows,widths)=>({table:{headerRows:1,dontBreakRows:true,widths:widths||headings.map(()=>'*'),body:[headings.map(text=>({text:clean(text),bold:true,color:'#ffffff',fillColor:'#53636d',margin:[4,5,4,5]})),...rows.map(row=>row.map(value=>({text:clean(value??'Unavailable'),margin:[4,5,4,5]})))]},fontSize:8,layout:{hLineWidth:()=>.4,vLineWidth:()=>0,hLineColor:()=>'#d9d9d9',fillColor:i=>i>0&&i%2===0?'#f5f5f3':null,paddingLeft:()=>0,paddingRight:()=>0}});
    const content=[{text:clean(model.title),style:'title'},{text:clean(model.description),style:'note',margin:[0,5,0,12]}];
    const identity=[{text:[{text:clean(model.period),bold:true},'  |  '+clean(model.workspace)],width:'*',margin:[0,6,0,0]}];
    for(const logo of logos)identity.push({svg:logo,width:24,height:24,margin:[4,0,0,0]});
    content.push({columns:identity,columnGap:4,margin:[0,0,0,10]},{canvas:[{type:'line',x1:0,y1:0,x2:width,y2:0,lineWidth:2,lineColor:t.accent}],margin:[0,0,0,10]});
    content.push({text:'Generated '+clean(model.generatedAt),style:'note'});
    if(model.capture)content.push({text:'Capture '+clean(model.capture),style:'note',margin:[0,3,0,0]});
    for(const section of model.sections||[]){
      const sectionStart=content.length;
      content.push(heading(section.title));
      if(section.note)content.push({text:clean(section.note),style:'note',margin:[0,0,0,8]});
      if(section.metrics?.length){
        for(let i=0;i<section.metrics.length;i+=2){const cards=section.metrics.slice(i,i+2).map(m=>({stack:[{text:clean(m.label),bold:true,fontSize:10},{text:clean(m.value??'Unavailable'),fontSize:21,bold:true,color:t.heading,margin:[0,5,0,5]},{text:clean(m.note),style:'note'},{text:clean(m.refreshed?'Microsoft refreshed '+m.refreshed:''),style:'note',margin:[0,3,0,0]}],margin:[10,9,10,9]}));if(cards.length===1)cards.push({text:''});content.push({table:{widths:['*','*'],body:[cards]},layout:{hLineWidth:()=>.5,vLineWidth:()=>.5,hLineColor:()=>'#d9d9d9',vLineColor:()=>'#d9d9d9',fillColor:()=>'#fafaf8'},margin:[0,0,0,8],unbreakable:true});}
      }
      if(section.chart){const drawing={svg:section.chart,fit:[width,260],alignment:'center',margin:[0,3,0,9]};if(!section.metrics?.length)content.push({stack:[...content.splice(sectionStart),drawing],unbreakable:true});else content.push(drawing);}
      if(section.headings&&section.rows?.length)content.push(table(section.headings,section.rows,section.widths));
      if(section.empty)content.push({text:clean(section.empty),style:'note'});
    }
    if(model.scope)content.push(heading('Report scope'),{text:clean(model.scope),style:'note'});
    return {info:{title:clean(model.title)+' - '+clean(model.period),subject:clean(model.description),creator:'Datasite Asset Intelligence'},pageSize:'A4',pageOrientation:'portrait',pageMargins:[36,34,36,42],defaultStyle:{font:'Roboto',fontSize:9,color:t.text,lineHeight:1.12},styles:{title:{fontSize:23,bold:true,color:t.heading},section:{fontSize:13,bold:true,color:t.heading},note:{fontSize:8,color:t.muted}},content,
      footer:(page,total)=>({columns:[{text:clean(model.title)+' | '+clean(model.period),width:'*'},{text:page+' / '+total,alignment:'right',width:40}],fontSize:8,color:t.muted,margin:[36,14,36,0]}),
      pageBreakBefore:node=>node.headlineLevel===1&&node.startPosition?.verticalRatio>.85};
  }
  let loading;
  function script(path){return new Promise((resolve,reject)=>{const n=document.createElement('script');n.src=path;n.onload=resolve;n.onerror=()=>{n.remove();reject(Error('Unable to load PDF export. Please retry.'));};document.head.append(n);});}
  async function library(){if(!loading)loading=(async()=>{if(!window.pdfMake)await script('/service/assets/pdfmake.min.js');await script('/service/assets/pdfmake-fonts.js');})().catch(e=>{loading=null;throw e;});await loading;return window.pdfMake;}
  async function download(model){
    const pdf=await library(),logos=[];
    if(model.products)for(const product of ['teams','sharepoint','onedrive','exchange']){const r=await fetch('/service/assets/'+product+'-product.svg',{credentials:'same-origin'});if(!r.ok)throw Error('Unable to load report product logos. Please retry.');logos.push(await r.text());}
    const bytes=await pdf.createPdf(build(model,{logos})).getBuffer(),url=URL.createObjectURL(new Blob([bytes],{type:'application/pdf'})),a=document.createElement('a');a.href=url;a.download=filename(model.title,model.period);a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
  }
  window.SamDashboardReport={filename,theme,chart,build,download};
})();
