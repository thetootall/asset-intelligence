"use strict";
(() => {
  const names={column:'Columns',horizontal:'Horizontal bars',line:'Lines',grouped:'Grouped bars',stacked:'Stacked bars',percent:'100% stacked',donut:'Donut',heatmap:'Heatmap',scatter:'Scatter plot'};
  const colors=['#ff7514','#53636d','#1f4d78','#9a6952'].map((c,i)=>`var(--dashboard-series-${i+1},${c})`);
  const el=(tag,text)=>{const n=document.createElement(tag);if(text!=null)n.textContent=String(text);return n;};
  const svg=(tag,attrs={},text)=>{const n=document.createElementNS('http://www.w3.org/2000/svg',tag);for(const [k,v] of Object.entries(attrs))n.setAttribute(k,String(v));if(text!=null)n.textContent=String(text);return n;};
  const numeric=v=>typeof v==='number'&&Number.isFinite(v)&&v>=0;
  const number=v=>numeric(v)?v.toLocaleString(undefined,{maximumFractionDigits:2}):'Unavailable';
  function allowed(source,w){
    if(w.kind==='trend'&&['application-activity','domain-activity'].includes(source))return Object.keys(names);
    if(source==='group-activity'&&w.kind==='breakdown')return ['horizontal','column','donut'];
    if(source==='migration-readiness'&&w.kind==='breakdown')return ['horizontal','column','stacked','percent','donut'];
    if(source==='m365-adoption'&&w.kind==='m365-section')return w.field==='trend'?['column','horizontal','line','heatmap']:w.field==='clients'?['horizontal','column']:[];
    return [];
  }
  function picker(host,source,w,fallback,draw){
    const choices=allowed(source,w),label=el('label','Chart'),select=el('select');label.className='dashboard-chart-picker';
    choices.forEach(type=>select.add(new Option(names[type],type)));select.value=w.chart_type||fallback;
    if(!choices.includes(select.value))throw Error('Unsupported chart for this report.');
    select.onchange=()=>{w.chart_type=select.value;draw(select.value);};label.append(select);host.append(label);return select;
  }
  function render(host,type,model){
    host.replaceChildren();
    const rows=model.rows||[],series=model.series||[],safe=rows.map(r=>({...r,values:series.map((_,i)=>numeric(r.values?.[i])?r.values[i]:null)}));
    if(!Object.hasOwn(names,type))throw Error('Unknown chart type.');
    if(['stacked','percent','donut'].includes(type)&&!model.exclusive){host.append(el('p','This chart needs mutually exclusive categories. Overlapping reporting windows and client populations cannot be combined.'));return;}
    if(type==='scatter'&&series.length!==2){host.append(el('p','Scatter plots require two metrics on the same records.'));return;}
    if(!safe.length||!safe.some(r=>r.values.some(numeric))){host.append(el('p','No complete numeric values are available.'));return;}
    const missing=safe.reduce((n,r)=>n+r.values.filter(v=>v===null).length,0);
    if(missing)host.append(el('p',`${missing} missing values remain unavailable; they are not plotted as zero.`));
    const W=920,H=type==='horizontal'?Math.max(300,80+safe.length*36):380,root=svg('svg',{viewBox:`0 0 ${W} ${H}`,role:'img','aria-label':`${model.title||names[type]}. Exact values are in the report table.`,class:'dashboard-viz',stroke:'none'});
    root.append(svg('title',{},model.title||names[type]));
    const color=i=>colors[i%colors.length],title=(node,text)=>{node.append(svg('title',{},text));return node;};
    const legend=el('div');legend.className='dashboard-chart-legend';series.forEach((label,i)=>{const item=el('span',label);item.style.borderColor=color(i);legend.append(item);});
    const peak=Math.max(0,...safe.map(r=>['stacked','percent'].includes(type)?r.values.every(numeric)?r.values.reduce((a,b)=>a+b,0):0:Math.max(0,...r.values.filter(numeric)))),max=Math.max(1,peak);
    const top=30,bottom=285,left=80,right=900,xStep=(right-left)/safe.length,y=v=>bottom-(bottom-top)*v/(type==='percent'?100:max);
    const tick=(v)=>new Intl.NumberFormat(undefined,{notation:'compact',maximumFractionDigits:1}).format(v);
    const axes=()=>{for(let i=0;i<5;i++){const v=(type==='percent'?100:max)*i/4;root.append(svg('line',{x1:left,x2:right,y1:y(v),y2:y(v),stroke:'currentColor','stroke-opacity':.15,'stroke-width':1}),svg('text',{x:left-8,y:y(v)+4,'text-anchor':'end'},tick(v)+(type==='percent'?'%':'')));}};
    const labels=()=>safe.forEach((r,i)=>{if(i===0||i===safe.length-1||i%Math.ceil(safe.length/8)===0)root.append(svg('text',{x:left+(i+.5)*xStep,y:310,'text-anchor':'middle'},r.label));});
    if(type==='donut'){
      if(missing){host.append(el('p','A donut requires complete values for every category.'));return;}
      const totals=series.map((_,i)=>safe.reduce((sum,r)=>sum+r.values[i],0)),total=totals.reduce((a,b)=>a+b,0);
      if(!total){host.append(el('p','All category totals are zero; there is no share to display.'));return;}
      let offset=0;const circumference=2*Math.PI*100;
      totals.forEach((v,i)=>{const length=v/total*circumference;if(v>0)root.append(title(svg('circle',{cx:460,cy:170,r:100,fill:'none',stroke:color(i),'stroke-width':48,'stroke-linecap':'butt','stroke-dasharray':`${length} ${circumference-length}`,'stroke-dashoffset':-offset,transform:'rotate(-90 460 170)'}),`${series[i]}: ${number(v)} (${(v/total*100).toFixed(1)}%)`));offset+=length;});
      root.append(svg('text',{x:460,y:170,'text-anchor':'middle'},number(total)),svg('text',{x:460,y:194,'text-anchor':'middle'},'Total'));
    }else if(type==='scatter'){
      const pairs=safe.filter(r=>r.values.every(numeric)),mx=Math.max(1,...pairs.map(r=>r.values[0])),my=Math.max(1,...pairs.map(r=>r.values[1]));
      if(!pairs.length){host.append(el('p','No records have both metric values.'));return;}
      for(let i=0;i<5;i++){const f=i/4;root.append(svg('text',{x:left+f*(right-left),y:310,'text-anchor':'middle'},tick(mx*f)),svg('text',{x:left-8,y:bottom-f*(bottom-top)+4,'text-anchor':'end'},tick(my*f)));}
      root.append(svg('line',{x1:left,x2:right,y1:bottom,y2:bottom,stroke:'currentColor'}),svg('line',{x1:left,x2:left,y1:top,y2:bottom,stroke:'currentColor'}));
      pairs.forEach(r=>root.append(title(svg('circle',{cx:left+r.values[0]/mx*(right-left),cy:bottom-r.values[1]/my*(bottom-top),r:5,fill:color(0),'fill-opacity':.75}),`${r.label}: ${series[0]} ${number(r.values[0])}; ${series[1]} ${number(r.values[1])}`)));
      root.append(svg('text',{x:490,y:350,'text-anchor':'middle'},series[0]),svg('text',{x:20,y:160,transform:'rotate(-90 20 160)','text-anchor':'middle'},series[1]));
    }else if(type==='heatmap'){
      const cellWidth=760/safe.length,cellHeight=Math.min(70,240/series.length);
      series.forEach((s,j)=>{root.append(svg('text',{x:140,y:50+j*cellHeight+cellHeight/2,'text-anchor':'end'},s));safe.forEach((r,i)=>{const v=r.values[j];root.append(title(svg('rect',{x:150+i*cellWidth,y:40+j*cellHeight,width:Math.max(1,cellWidth-2),height:cellHeight-2,fill:v===null?'var(--border,#ddd)':color(j),'fill-opacity':v===null?1:.12+.88*v/max}),`${r.label} · ${s}: ${number(v)}`));if(safe.length<=10)root.append(svg('text',{x:150+(i+.5)*cellWidth,y:40+j*cellHeight+cellHeight/2,'text-anchor':'middle'},v===null?'—':tick(v)));});});
      safe.forEach((r,i)=>{if(i===0||i===safe.length-1||i%Math.ceil(safe.length/8)===0)root.append(svg('text',{x:150+(i+.5)*cellWidth,y:65+series.length*cellHeight,'text-anchor':'middle'},r.label));});
      root.append(svg('text',{x:150,y:350},`Lighter = 0; darker = ${number(peak)}. Gray = unavailable.`));
    }else if(type==='horizontal'){
      safe.forEach((r,i)=>{const v=r.values[0],yy=35+i*36;root.append(svg('text',{x:210,y:yy+16,'text-anchor':'end'},r.label));if(v!==null)root.append(title(svg('rect',{x:225,y:yy,width:540*v/max,height:22,fill:color(0)}),`${r.label}: ${number(v)}`));root.append(svg('text',{x:780,y:yy+16},number(v)));});
    }else{
      axes();labels();
      if(type==='line')series.forEach((s,j)=>{let path='',connected=false;safe.forEach((r,i)=>{const v=r.values[j];if(v===null){connected=false;return;}const xx=left+(i+.5)*xStep;path+=(connected?'L':'M')+xx+' '+y(v)+' ';connected=true;root.append(title(svg('circle',{cx:xx,cy:y(v),r:4,fill:color(j)}),`${r.label} · ${s}: ${number(v)}`));});root.append(svg('path',{d:path,fill:'none',stroke:color(j),'stroke-width':2}));});
      else safe.forEach((r,i)=>{
        const stack=['stacked','percent'].includes(type);if(stack&&!r.values.every(numeric))return;
        const total=r.values.reduce((sum,v)=>sum+(v??0),0);let base=0;
        r.values.forEach((v,j)=>{if(v===null)return;const amount=type==='percent'?(total?v/total*100:0):v,slot=stack?xStep*.7:xStep*.7/series.length,xx=left+i*xStep+xStep*.15+(stack?0:j*slot),yy=y(amount+(stack?base:0));root.append(title(svg('rect',{x:xx,y:yy,width:Math.max(1,slot-2),height:y(stack?base:0)-yy,fill:color(j),stroke:r.partial?'currentColor':'none','stroke-width':r.partial?2:0}),`${r.label} · ${series[j]}: ${number(v)}${type==='percent'?' ('+amount.toFixed(1)+'%)':''}`));if(safe.length<=8&&!stack)root.append(svg('text',{x:xx+slot/2,y:yy-6,'text-anchor':'middle'},number(v)));if(stack)base+=amount;});
      });
    }
    host.append(root,legend);
  }
  window.SamDashboardCharts={allowed,picker,render,names};
})();
