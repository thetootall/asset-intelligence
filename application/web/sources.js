"use strict";

(() => {
  const $ = selector => document.querySelector(selector);
  const sourceActions = [$(".source-column-picker"), $("#export-csv"), $("#export-pdf")].filter(Boolean);
  const initial = new URLSearchParams(location.search);
  const state = { sources: [], source: initial.get("source") || "", collection: initial.get("collection") || "", parentId: initial.get("parent_id") || "", q: initial.get("q") || "", field: initial.get("field") || "", value: initial.get("value") || "", sort: initial.get("sort") || "", direction: initial.get("direction") === "desc" ? "desc" : "asc", page: Math.max(1, Number(initial.get("page")) || 1), pageSize: [25, 50, 100].includes(Number(initial.get("page_size"))) ? Number(initial.get("page_size")) : 50, columns: [], visible: [], rows: [], total: 0, request: 0, rawRequest: 0, controller: null, loading: false, loadedRows: false, columnKey: "" };
  const list = value => Array.isArray(value) ? value : [];
  const present = value => value !== null && value !== undefined && value !== "";
  const number = value => present(value) && Number.isFinite(Number(value)) ? Number(value).toLocaleString() : "—";
  const node = (tag, className, text) => { const element = document.createElement(tag); if (className) element.className = className; if (text !== undefined) element.textContent = String(text); return element; };
  const selectedSource = () => state.sources.find(source => source.id === state.source);
  const selectedCollection = () => list(selectedSource()?.collections).find(collection => collection.name === state.collection);
  function formattedDate(value) { if (!value) return "Not recorded"; const date = new Date(value); return Number.isNaN(date.getTime()) ? String(value) : date.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" }); }
  function error(message) { $("#source-error").textContent = message; $("#source-error").hidden = !message; }
  async function api(path, signal) {
    const response = await fetch(path, { credentials: "same-origin", headers: { Accept: "application/json" }, signal });
    if (!response.ok) {
      let message = `Request failed (${response.status}).`;
      try { const body = await response.json(); message = body.error || body.message || message; } catch (_) { /* Keep the HTTP status. */ }
      if (response.status === 403) message = "Source explorer requires collection read access.";
      if (response.status === 401) message = "Your session has expired. Sign in again to explore source records.";
      throw new Error(message);
    }
    return response.json();
  }
  const gridKey=()=>`source:${state.source}:${state.collection}`;
  function params(paginated = true) {
    const query = new URLSearchParams({ collection: state.collection });
    if (state.parentId) query.set("parent_id", state.parentId);
    for (const key of ["q", "field", "value", "sort"]) if (state[key]) query.set(key, state[key]);
    if (state.sort) query.set("direction", state.direction);
    const grid=window.SamTable?.query(gridKey());if(grid){query.set('filters',JSON.stringify(grid.filters));if(grid.sort){query.set('sort',grid.sort);query.set('direction',grid.direction);}}
    if (paginated) { query.set("page", state.page); query.set("page_size", state.pageSize); }
    else if(state.visible.length) query.set('columns',JSON.stringify(state.visible));
    return query;
  }
  function updateUrl() { const query = params(); query.set("source", state.source); const workspace=new URLSearchParams(location.search).get("workspace"); if(workspace)query.set("workspace",workspace); history.replaceState(null, "", `/insights/explorer?${query}`); }
  function controls() {
    const hasCollection = Boolean(selectedCollection());
    $("#refresh-source").disabled = state.loading;
    $("#export-pdf").disabled = state.loading || !hasCollection || !state.loadedRows || !!state.printing;
    $("#source-select").disabled = !state.sources.length;
    $("#collection-select").disabled = !list(selectedSource()?.collections).length;
    $("#previous-page").disabled = state.loading || state.page <= 1;
    $("#next-page").disabled = state.loading || state.page * state.pageSize >= state.total;
    $("#export-csv").setAttribute("aria-disabled", String(state.loading || !hasCollection || !state.loadedRows));
    if (hasCollection && !state.loading && state.loadedRows) $("#export-csv").href = `/service/api/sources/${encodeURIComponent(state.source)}/export.csv?${params(false)}`;
    else $("#export-csv").removeAttribute("href");
    $(".source-results-card").setAttribute("aria-busy", String(state.loading));
  }
  function metadata(source) {
    const container = $("#source-metadata"); container.replaceChildren();
    if (!source) return;
    const add = (label, value) => { const item = node("span"); item.append(node("strong", "", `${label}: `), document.createTextNode(value)); container.append(item); };
    add("Collected", formattedDate(source.source_completed_at || source.file_modified_at));
    add("Indexed", formattedDate(source.imported_at));
    add("Collections", number(list(source.collections).length));
    if (source.status) add("Status", source.status);
    if (source.sha256) { const details = node("details"); details.append(node("summary", "", "Snapshot fingerprint"), node("code", "", source.sha256)); container.append(details); }
    if (source.error || source.warning) container.append(node("p", "source-unavailable-note", source.error || source.warning));
    if (state.parentId) {
      const scope = node("div", "source-scope");
      scope.append(node("strong", "", "Linked to object"), node("code", "", state.parentId));
      const clear = node("button", "text-button", "Clear scope"); clear.type = "button";
      clear.addEventListener("click", () => { state.parentId = ""; state.page = 1; metadata(selectedSource()); loadRows(); }); scope.append(clear); container.append(scope);
    }
    $("#page-title").textContent = source.label || source.id;
    document.title = `${source.label || source.id} · Source explorer · Datasite`;
    $("#source-footer").textContent = `Collected ${formattedDate(source.source_completed_at || source.file_modified_at)} · Values reflect this source snapshot.`;
  }
  function sourceSelectors() {
    const select = $("#source-select");
    select.replaceChildren(...state.sources.map(source => { const option = node("option", "", source.label || source.id); option.value = source.id; return option; }));
    select.value = state.source;
    collectionSelector();
  }
  function collectionSelector() {
    const source = selectedSource();
    const collections = list(source?.collections);
    if (!collections.some(collection => collection.name === state.collection)) {
      const primary = ["resources", "users", "assignments", "packages", "records", "softwareassets", "rows", "catalog_rows"].map(name => collections.find(collection => collection.name.toLowerCase() === name)).find(Boolean);
      state.collection = primary?.name || collections.find(collection => collection.name !== "Metadata")?.name || collections[0]?.name || "";
    }
    $("#collection-select").replaceChildren(...collections.map(collection => { const option = node("option", "", `${collection.name} · ${number(collection.count)} records`); option.value = collection.name; return option; }));
    if (!collections.length) $("#collection-select").append(node("option", "", "No indexed collections"));
    $("#collection-select").value = state.collection;
    metadata(source);
  }
  function resetQuery() { state.page = 1; state.sort = ""; state.field = ""; state.value = ""; state.q = ""; state.direction = "asc"; $("#source-search").value = ""; $("#value-filter").value = ""; }
  const columnStorageKey=()=>`sam:source-columns:v1:${window.samTenant||'DSUS'}:${state.source}:${state.collection}`;
  function defaultColumns(columns){
    const preferred=['SvrRequestKey','DisplayName','Name','Summary','OfficialApplicationName','Owner','UserPrincipalName','UserDisplayName','Status','BusinessUnit','VendorName','Id'];
    return [...preferred.filter(key=>columns.includes(key)),...columns.filter(key=>!preferred.includes(key))].slice(0,8);
  }
  function saveColumns(){
    try{localStorage.setItem(columnStorageKey(),JSON.stringify({columns:state.visible}));$('#column-save-status').textContent='Columns saved for this collection in this browser.';}
    catch{$('#column-save-status').textContent='Browser storage is unavailable. Columns apply for this visit only.';}
  }
  function resetColumns(){
    state.visible=defaultColumns(state.columns);renderColumnChoices();renderTable();saveColumns();
  }
  function renderColumnChoices(){
    const choices=$('#column-options');choices.replaceChildren();
    const ordered=[...state.visible,...state.columns.filter(key=>!state.visible.includes(key))];
    ordered.forEach(column=>{
      const item=node('div','source-column-choice'),input=node('input');input.type='checkbox';input.checked=state.visible.includes(column);
      const label=node('label');label.append(input,node('span','',column));item.append(label);
      input.addEventListener('change',()=>{
        if(!input.checked&&state.visible.length===1){input.checked=true;return;}
        state.visible=input.checked?[...state.visible,column]:state.visible.filter(key=>key!==column);
        $('#column-save-status').textContent='Unsaved column changes';renderColumnChoices();renderTable();
      });
      if(input.checked){for(const [offset,symbol,word] of [[-1,'↑','left'],[1,'↓','right']]){
        const move=node('button','text-button',symbol);move.type='button';move.title=`Move ${column} ${word}`;move.setAttribute('aria-label',move.title);
        const index=state.visible.indexOf(column);move.disabled=index+offset<0||index+offset>=state.visible.length;
        move.addEventListener('click',()=>{[state.visible[index],state.visible[index+offset]]=[state.visible[index+offset],state.visible[index]];$('#column-save-status').textContent='Unsaved column changes';renderColumnChoices();renderTable();});item.append(move);
      }}choices.append(item);
    });
  }
  function configureColumns(columns, searchable) {
    state.searchable=Array.isArray(searchable)?searchable:columns;
    state.columns=[...new Set(columns)];const key=columnStorageKey(),defaults=defaultColumns(state.columns);
    if(state.columnKey!==key){
      state.columnKey=key;state.visible=defaults;
      try{const saved=JSON.parse(localStorage.getItem(key)||'null');if(Array.isArray(saved?.columns))state.visible=[...new Set(saved.columns)].filter(column=>state.columns.includes(column));}catch{/* Malformed or blocked storage uses schema defaults. */}
      $('#column-save-status').textContent='Choose and order columns, then save for this collection in this browser.';
    }else state.visible=state.visible.filter(column=>state.columns.includes(column));
    if(!state.visible.length)state.visible=defaults;
    const field=$('#field-filter'),any=node('option','','Any column');any.value='';field.replaceChildren(any);
    state.searchable.forEach(column=>{const option=node('option','',column);option.value=column;field.append(option);});field.value=state.field;
    for(const selector of ['#source-search','#field-filter','#value-filter'])$(selector).disabled=!state.searchable.length;
    $('#save-columns').disabled=!columns.length;$('#reset-columns').disabled=!columns.length;renderColumnChoices();
  }
  // Only directory object IDs are used here; client/application IDs are not service principal IDs.
  const guid = value => typeof value === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(value);
  function objectLink(key, value, row) {
    if (['SvrRequestKey','JiraIssueUrl'].includes(key) && typeof row.JiraIssueUrl==='string') {
      try {const u=new URL(row.JiraIssueUrl);if(u.protocol==='https:' && u.hostname.endsWith('.atlassian.net') && !u.username && !u.password && /^\/browse\/[A-Za-z0-9-]+$/.test(u.pathname))return u.href;}catch{}
    }
    if (!guid(value)) return null;
    const field = key.toLowerCase().replace(/[_ -]/g, "");
    const kind = selectedSource()?.kind || state.source;
    const tenant = recordTenant(row);
    if (field === "id" && state.collection === "Members") {
      const memberType = String(row.MemberType || row.ObjectType || row["@odata.type"] || "").toLowerCase().replace("#microsoft.graph.", "");
      if (["user", "group"].includes(memberType)) return window.EntraLinks?.href(memberType, value, tenant);
    }
    if (["groupid", "groupobjectid"].includes(field) || ["id", "resourceid"].includes(field) && ["groups", "governance"].includes(kind) && !state.collection.toLowerCase().includes("member")) return window.EntraLinks?.href("group", value, tenant);
    if (["userid", "userobjectid"].includes(field) || field === "id" && kind === "users") return window.EntraLinks?.href("user", value, tenant);
    if (["serviceprincipalid", "serviceprincipalobjectid"].includes(field) || field === "resourceid" && ["enterprise", "assignments", "provisioning", "access"].includes(kind) || field === "id" && kind === "enterprise") return window.EntraLinks?.href("application", value, tenant);
    if (["accesspackageid", "packageid"].includes(field)) return window.EntraLinks?.href("package", value, tenant);
    if (field === "principalid") { const principalType = String(row.PrincipalType || row.principalType || "").toLowerCase(); if (principalType === "group") return objectLink("GroupId", value, row); if (principalType === "user") return objectLink("UserId", value, row); }
    return null;
  }
  function externalLink(label, href) { const link = node("a", "source-object-link", label); link.href = href; link.target = "_blank"; link.rel = "noopener noreferrer"; link.title = href.includes("/browse/") ? "Open Jira request (new tab)" : "Open this object in Microsoft Entra (new tab)"; return link; }
  function namedObjectLink(key, row) {
    const field = key.toLowerCase().replace(/[_ -]/g, "");
    const value = (...names) => names.map(name => row[name]).find(guid);
    if (["groupname", "groupdisplayname"].includes(field)) return objectLink("GroupId", value("GroupId", "groupId", "GroupObjectId"), row);
    if (["username", "userdisplayname", "userprincipalname"].includes(field)) return objectLink("UserId", value("UserId", "userId", "UserObjectId"), row);
    if (["appdisplayname", "applicationname", "serviceprincipalname", "serviceprincipaldisplayname"].includes(field)) return objectLink("ServicePrincipalId", value("ServicePrincipalId", "servicePrincipalId", "ServicePrincipalObjectId"), row);
    if (["principalname", "principaldisplayname"].includes(field)) return objectLink("PrincipalId", value("PrincipalId", "principalId"), row);
    if (["name", "displayname"].includes(field)) {
      const kind = selectedSource()?.kind || state.source;
      if (["groups", "governance"].includes(kind) && !state.collection.toLowerCase().includes("member")) return objectLink("GroupId", value("ResourceId", "Id", "id", "GroupId", "GroupObjectId"), row);
      if (kind === "users") return objectLink("UserId", value("Id", "id", "UserId"), row);
      if (kind === "enterprise") return objectLink("ServicePrincipalId", value("Id", "id", "ServicePrincipalId"), row);
      if (state.collection === "Members") return objectLink("Id", value("Id", "id", "MemberId", "UserId"), row);
    }
    return null;
  }
  function recordTenant(row={}) {
    const source=selectedSource(),explicit=[row.TenantId,row.TenantCode,row.tenant_id,source?.tenant_id,source?.metadata?.TenantId,source?.metadata?.TenantCode,source?.metadata?.tenant_id].find(guid);
    if(explicit)return explicit;
    const directories=[...new Set(state.sources.filter(s=>['users','enterprise'].includes(s.id)).map(s=>[s.tenant_id,s.metadata?.TenantId,s.metadata?.TenantCode,s.metadata?.tenant_id].find(guid)).filter(Boolean).map(id=>id.toLowerCase()))];
    return directories.length===1?directories[0]:'';
  }
  function localField(key,value,row){
    const field=key.toLowerCase().replace(/[_ -]/g,''),tenant=recordTenant(row);
    if(!tenant||typeof value!=='string'||!value.trim())return null;
    if(['workdaybusinesslinecode','workdaybusinesslinecodename','businessunit'].includes(field))return window.SamObjects.link({type:'business-unit',id:value,tenant},value);
    if(['owner','applicationowner','businessowner','technicalowner','reporter','assignee','creator','requester','requestedby','username','userdisplayname','userprincipalname','ownerdisplayname','ownerprincipalname'].includes(field)){
      const personField=['owner','applicationowner','businessowner','technicalowner','reporter','assignee','creator','requester','requestedby'].includes(field);
      const id=personField?null:[row.UserId,row.UserObjectId,(selectedSource()?.kind||state.source)==='users'?row.Id:null].find(guid);
      return window.SamObjects.link({type:'user',...(id?{id}:{lookup:value}),tenant},value);
    }
    return null;
  }
  function recordButton(label,record){const b=node('button','text-button source-record-button',label);b.type='button';b.onclick=()=>openRaw(record);return b;}
  function renderValue(key, value, row, record) {
    if (value === null || value === undefined) return node("span", "source-null-value", "—");
    if(['SvrRequestKey','JiraIssueUrl'].includes(key)){
      const href=objectLink(key,value,row),wrapper=node('span','platform-object-link');
      wrapper.append(record?recordButton(key==='JiraIssueUrl'?(row.SvrRequestKey||value):value,record):node('span','',value));
      if(href){const link=externalLink('↗',href);link.className='source-jira-window';link.title=`Open ${row.SvrRequestKey||'Jira request'} in Jira (new window)`;link.setAttribute('aria-label',link.title);wrapper.append(link);}return wrapper;
    }
    if(record && ['DisplayName','Summary','OfficialApplicationName'].includes(key) && state.source==='svr')return recordButton(value,record);
    const platform=localField(key,value,row);if(platform)return platform;
    const href = objectLink(key, value, row) || (typeof value === "string" ? namedObjectLink(key, row) : null);
    if (href) {const ref=window.SamObjects.fromUrl(href);return ref?window.SamObjects.link(ref,value):externalLink(value,href);}
    if (typeof value === "object") {
      if (value._preview === "array") {
        const label = `${number(value.count)} ${Number(value.count) === 1 ? "item" : "items"}`;
        const nested = list(selectedSource()?.collections).find(collection => collection.name.toLowerCase() === key.toLowerCase());
        const parent = record?.object_id || row.ResourceId || row.ServicePrincipalId || row.GroupId || row.Id;
        if (nested && parent && Number(value.count) > 0) {
          const link = node("a", "source-object-link", `${label} ↗`);
          link.href = `/insights/explorer?${new URLSearchParams({ source: state.source, collection: nested.name, parent_id: String(parent) })}`;
          link.target = "_blank"; link.rel = "noopener noreferrer"; link.title = `Explore ${nested.name} for this record in a new tab`;
          return link;
        }
        return node("span", "source-nested-value", label);
      }
      if (value._preview === "object") return node("span", "source-nested-value", `${number(value.fields)} fields · View JSON`);
      const preview = node("span", "source-cell-preview source-nested-value", JSON.stringify(value)); preview.title = "Open JSON to inspect the full nested value"; return preview;
    }
    return node("span", `source-cell-preview${guid(value) ? " source-object-id" : ""}`, typeof value === "boolean" ? String(value) : value);
  }
  function renderTable() {
    controls();
    const header = node("tr");
    state.visible.forEach(column => {
      const th = node("th"); th.scope = "col"; th.setAttribute("aria-sort", state.sort === column ? state.direction === "asc" ? "ascending" : "descending" : "none");
      const button = node("button", "sort-button", column); button.type = "button";
      if (state.sort === column) button.append(node("span", "sort-indicator", state.direction === "asc" ? "↑" : "↓"));
      button.addEventListener("click", () => { state.direction = state.sort === column && state.direction === "asc" ? "desc" : "asc"; state.sort = column; state.page = 1; loadRows(); });
      th.append(button); header.append(th);
    });
    header.append(node("th", "", "Details")); $("#source-table-head").replaceChildren(header);
    $("#source-table-body").replaceChildren(...state.rows.map((record, index) => {
      const tr = node("tr","source-record-row"); const data = record.data ?? {};
      tr.tabIndex=0;tr.setAttribute('aria-label',`Open record ${data.SvrRequestKey||data.DisplayName||record.row_id}`);
      tr.addEventListener('click',event=>{if(!event.target.closest('a,button,input,select,summary'))openRaw(record);});
      tr.addEventListener('keydown',event=>{if(event.target===tr&&['Enter',' '].includes(event.key)){event.preventDefault();openRaw(record);}});
      state.visible.forEach(column => { const td = node("td"); td.append(renderValue(column, data[column], data, record)); tr.append(td); });
      const action = node("td"); const button = node("button", "text-button source-record-button", "View record"); button.type = "button"; button.setAttribute("aria-label", `View record details for ${record.data?.SvrRequestKey || (record.row_id ?? (state.page - 1) * state.pageSize + index + 1)}`); button.addEventListener("click", () => openRaw(record)); action.append(button); tr.append(action); return tr;
    }));
    $("#source-table-wrap").hidden = false; $("#source-empty").hidden = Boolean(state.rows.length);
    $("#source-empty-text").textContent = selectedCollection() ? "Try a different search or clear the filters." : "Ingest this source in Collection Service to index its records.";
    const columns=state.visible.map(key=>({key,label:key,sortable:state.searchable?.includes(key)!==false,filterable:state.searchable?.includes(key)!==false,get:r=>r.data?.[key]}));columns.push({key:'__raw',label:'Raw record',get:()=>'',sortable:false,filterable:false});for(const key of state.columns.filter(key=>!state.visible.includes(key)))columns.push({key,label:key,sortable:state.searchable?.includes(key)!==false,filterable:state.searchable?.includes(key)!==false,get:r=>r.data?.[key]});
    window.SamTable?.configure(gridKey(),columns,state.rows,()=>{state.page=1;loadRows();},true);
    window.SamTable?.attach($('#source-table'),gridKey());
    const toolbar=$('#source-table-wrap').previousElementSibling;
    if(toolbar?.classList.contains('table-tools'))toolbar.append(...sourceActions);
    const first = state.total ? (state.page - 1) * state.pageSize + 1 : 0; const last = state.total ? Math.min(state.page * state.pageSize, state.total) : 0;
    $("#record-range").textContent = `${number(first)}–${number(last)} of ${number(state.total)} matching records`;
    $("#page-status").textContent = `Page ${number(state.page)} of ${number(Math.max(1, Math.ceil(state.total / state.pageSize)))}`;
    $("#collection-description").textContent = `${state.collection || "No collection"} · ${number(selectedCollection()?.count)} source records · ${state.visible.length} of ${state.columns.length} columns shown`;
  }
  const fieldLabel=key=>key.replace(/([a-z0-9])([A-Z])/g,'$1 $2');
  function sourceFields(raw,keys=Object.keys(raw)) {
    const dl=node('dl','platform-fields');
    for(const key of keys){
      const value=raw[key],dd=node('dd'),dt=node('dt','',fieldLabel(key));dt.title=key;
      if(value&&typeof value==='object'){
        const detail=node('details');detail.append(node('summary','',Array.isArray(value)?`${value.length} items`:'View fields'),node('pre','',JSON.stringify(value,null,2)));dd.append(detail);
      }else if(key.endsWith('Date')&&value)dd.append(node('span','',formattedDate(value)));
      else dd.append(renderValue(key,value,raw,null));
      dl.append(dt,dd);
    }
    return dl;
  }
  function descriptionText(value){
    if(typeof value==='string')return value;
    if(!value||typeof value!=='object')return '';
    if(Array.isArray(value))return value.map(descriptionText).join('');
    if(value.type==='hardBreak')return '\n';
    const text=typeof value.text==='string'?value.text:descriptionText(value.content);
    return text+(['paragraph','heading','listItem','blockquote'].includes(value.type)?'\n':'');
  }
  function svrDetails(raw) {
    const host=node('div','svr-quick-view'),grid=node('div','svr-summary-grid'),used=new Set();
    const requestKeys=['Status','Resolution','OfficialApplicationName','VendorName','AssessmentType','BusinessUnit','Priority','CreatedDate','UpdatedDate','ResolvedDate','DueDate'];
    if(raw.VendorName===raw.OfficialApplicationName)requestKeys.splice(requestKeys.indexOf('VendorName'),1);
    const section=(title,keys)=>{keys.forEach(key=>used.add(key));const card=node('section','svr-summary-card');card.append(node('h3','',title),sourceFields(raw,keys));return card;};
    host.append(node('p','svr-request-summary',raw.Summary||raw.DisplayName||'Summary not recorded'));
    if(raw.ScopeStatus||typeof raw.InFilter==='boolean')host.append(node('p','small-label',raw.InFilter===false?'Retained request · Outside the current Jira filter':raw.InFilter===true?'Included in the current Jira filter':String(raw.ScopeStatus)));
    grid.append(section('Request',requestKeys));
    const people=section('People',['Owner','ApplicationOwner','Reporter','Assignee','Creator'].filter(key=>present(raw[key])&&(key!=='ApplicationOwner'||raw[key]!==raw.Owner)));
    if(!['Owner','ApplicationOwner','Reporter','Assignee','Creator'].some(key=>present(raw[key])))people.append(node('p','small-label','No people recorded.'));
    if(raw.OwnerSource)people.append(node('p','small-label',`Owner source: ${raw.OwnerSource}`));
    const matchLabel=status=>({Candidate:'One directory candidate',Ambiguous:'Multiple directory candidates',Unmatched:'No directory match',EvidenceUnavailable:'Directory evidence unavailable'}[status]||status||'Match status not recorded');
    const tenant=recordTenant(raw),workspace=window.samTenant||'DSUS';
    function candidates(title,items,status,kind){
      const card=node('section','svr-summary-card');card.append(node('h3','',title),node('p','small-label',matchLabel(status)));
      if(items.length)card.append(node('p','small-label','Collected candidates; this view does not approve portfolio relationships.'));
      const ul=node('ul','svr-candidates');
      for(const item of items){
        const id=kind==='user'?item.Id:item.ServicePrincipalId,li=node('li');
        li.append(window.SamObjects.link({type:kind,id,tenant,workspace},item.DisplayName||item.UserPrincipalName||id||'Unnamed candidate'));
        if(kind==='user'&&item.UserPrincipalName)li.append(node('p','small-label',item.UserPrincipalName));
        if(id)li.append(node('p','source-object-id',id));
        if(guid(id)){
          const evidence=node('a','text-button','View source evidence ↗');evidence.href='/insights/explorer?'+new URLSearchParams({source:kind==='user'?'users':'enterprise',collection:kind==='user'?'Users':'Resources',field:kind==='user'?'Id':'ServicePrincipalId',value:id,workspace});evidence.target='_blank';evidence.rel='noopener noreferrer';li.append(evidence);
        }
        ul.append(li);
      }
      card.append(ul);return card;
    }
    const owners=list(raw.OwnerCandidates);if(owners.length||raw.OwnerMatchStatus)people.append(candidates('Owner directory matches',owners,raw.OwnerMatchStatus,'user'));
    grid.append(people);host.append(grid,candidates('Application directory matches',list(raw.ApplicationCandidates),raw.ApplicationMatchStatus,'application'));
    const description=descriptionText(raw.Description).trim();
    if(description){const details=node('details','svr-description');details.append(node('summary','','Description'),node('p','svr-description-text',description));host.append(details);}
    ['SvrRequestKey','Summary','DisplayName','Description','SourceFields','JiraIssueUrl','OwnerCandidates','ApplicationCandidates','OwnerMatchStatus','ApplicationMatchStatus','CandidateMatchMethod','ScopeStatus','InFilter','OwnerSource','VendorName','ApplicationOwner'].forEach(key=>used.add(key));
    const other=Object.keys(raw).filter(key=>!used.has(key));
    if(other.length){const details=node('details','svr-additional');details.append(node('summary','','Additional source fields'),sourceFields(raw,other));host.append(details);}
    return host;
  }
  function recordLinks(raw) {
    const host=$('#raw-links');host.replaceChildren();const seen=new Set();
    for(const [key,value] of Object.entries(raw)){
      const href=objectLink(key,value,raw);if(!href||seen.has(href))continue;seen.add(href);
      host.append(externalLink(['SvrRequestKey','JiraIssueUrl'].includes(key)?'Open in Jira ↗':`Open ${fieldLabel(key)} in Entra ↗`,href));
    }
  }
  async function openRaw(record) {
    const url=new URL(location.href); url.pathname="/insights/explorer"; url.searchParams.set("row_id",String(record.row_id)); history.replaceState(null,"",url);
    const request = ++state.rawRequest;
    const svr=state.source==='svr'||selectedSource()?.kind==='svr';
    $('#raw-kind').textContent=svr?'SOFTWARE VENDOR REVIEW':'COLLECTED RECORD';
    $('#raw-error').hidden=true;$('#raw-error').textContent='';$('#raw-json-disclosure').open=false;
    $("#raw-title").textContent = record.data?.SvrRequestKey||record.data?.DisplayName||`Record ${record.row_id ?? ""}`;
    $("#raw-context").textContent = `${selectedSource()?.label || state.source} / ${state.collection} · Collected ${formattedDate(selectedSource()?.source_completed_at)}`;
    $("#raw-json").textContent = "Loading full source record…";
    $('#raw-fields').replaceChildren(node('p','small-label','Loading record details…'));
    const links = $("#raw-links"); links.replaceChildren();
    const bigger=$('#raw-open-window');bigger.href='/insights/explorer?'+new URLSearchParams({source:state.source,collection:state.collection,row_id:String(record.row_id),workspace:window.samTenant||'DSUS'});bigger.target='_blank';bigger.rel='noopener noreferrer';
    recordLinks(record.data||{});
    window.SamObjects.prepareDialog($("#raw-dialog")).showModal();
    try {
      const full = await api(`/service/api/sources/${encodeURIComponent(state.source)}/row/${encodeURIComponent(record.row_id)}?${new URLSearchParams({ collection: state.collection })}`);
      if (request === state.rawRequest) {
        const raw=full.data??full.row?.data??full;$('#raw-json').textContent=JSON.stringify(raw,null,2);
        $('#raw-title').textContent=raw.SvrRequestKey||raw.DisplayName||`Record ${record.row_id??''}`;
        recordLinks(raw);$('#raw-fields').replaceChildren(svr?svrDetails(raw):sourceFields(raw));
      }
    } catch (failure) { if (request === state.rawRequest) {const message=`Unable to load the full record: ${failure.message}`;$('#raw-json').textContent=message;$('#raw-fields').replaceChildren();$('#raw-error').textContent=message;$('#raw-error').hidden=false;} }
  }
  async function exportPdf(){
    if(state.printing||state.loading||!state.loadedRows)return;
    state.printing=true;controls();error('');
    const title=`${selectedSource()?.label||state.source} · ${state.collection}`,collected=formattedDate(selectedSource()?.source_completed_at),workspace=window.samTenant||'DSUS';
    try{
      const response=await fetch(`/service/api/sources/${encodeURIComponent(state.source)}/export.csv?${params(false)}`,{credentials:'same-origin'});
      if(!response.ok)throw new Error(`Report export failed (${response.status}).`);
      const [headings,...rows]=window.SamTable.parseCsv(await response.text());
      await window.SamTable.printReport({title,context:`${workspace} · ${rows.length} filtered records · Collected ${collected}`,headings,rows});
    }catch(failure){error(failure.message);}finally{state.printing=false;controls();}
  }
  async function loadRows() {
    state.controller?.abort(); state.controller = new AbortController(); const request = ++state.request;
    state.loading = true; state.loadedRows = false; controls(); error(""); updateUrl();
    try {
      if (!state.collection) { state.rows = []; state.total = 0; configureColumns([]); renderTable(); return; }
      const data = await api(`/service/api/sources/${encodeURIComponent(state.source)}/rows?${params()}`, state.controller.signal);
      if (request !== state.request) return;
      state.rows = list(data.rows); state.total = Number(data.total) || 0; state.page = Number(data.page) || state.page;
      const lastPage = Math.max(1, Math.ceil(state.total / state.pageSize));
      if (state.page > lastPage) { state.page = lastPage; loadRows(); return; }
      if (data.source) { const current = selectedSource(); if (current) Object.assign(current, data.source, { collections: current.collections }); metadata(selectedSource()); }
      configureColumns(list(data.columns).map(column => typeof column === "string" ? column : column.name).filter(Boolean),data.searchable_columns); state.loadedRows = true; renderTable();
    } catch (failure) { if (failure.name !== "AbortError") { error(failure.message); state.rows = []; state.total = 0; renderTable(); } }
    finally { if (request === state.request) { state.loading = false; controls(); } }
  }
  async function loadSources() {
    state.loading = true; controls(); error("");
    try {
      const data = await api("/service/api/sources"); state.sources = list(data.sources);
      if (!state.sources.some(source => source.id === state.source)) state.source = state.sources[0]?.id || "";
      sourceSelectors(); await loadRows();
      if(initial.get('row_id')&&!state.openedInitialRow){state.openedInitialRow=true;await openRaw({row_id:initial.get('row_id')});}
      else if(initial.get('open_record')==='true'&&!state.openedInitialRow&&state.source==='svr'&&state.field==='SvrRequestKey'){
        state.openedInitialRow=true;
        const matches=state.rows.filter(r=>r.data?.SvrRequestKey===state.value);
        if(state.total===1&&matches.length===1)await openRaw(matches[0]);
        else error('The requested SVR was not uniquely found in accepted evidence. Review the filtered results.');
      }
    } catch (failure) { error(failure.message); $("#record-range").textContent = "Source data is unavailable."; }
    finally { state.loading = false; controls(); }
  }
  $("#source-search").value = state.q; $("#value-filter").value = state.value; $("#page-size").value = String(state.pageSize);
  $("#source-select").addEventListener("change", event => { state.source = event.target.value; state.collection = ""; state.parentId = ""; resetQuery(); collectionSelector(); loadRows(); });
  $("#collection-select").addEventListener("change", event => { state.collection = event.target.value; state.parentId = ""; resetQuery(); metadata(selectedSource()); loadRows(); });
  $("#source-filter-form").addEventListener("submit", event => { event.preventDefault(); state.q = $("#source-search").value.trim(); state.field = $("#field-filter").value; state.value = $("#value-filter").value.trim(); state.page = 1; loadRows(); });
  $("#clear-filters").addEventListener("click", () => { resetQuery(); loadRows(); });
  $("#page-size").addEventListener("change", event => { state.pageSize = Number(event.target.value); state.page = 1; loadRows(); });
  $("#previous-page").addEventListener("click", () => { if (state.page > 1) { state.page--; loadRows(); } });
  $("#next-page").addEventListener("click", () => { if (state.page * state.pageSize < state.total) { state.page++; loadRows(); } });
  $("#refresh-source").addEventListener("click", loadSources);
  $("#save-columns").addEventListener("click",saveColumns);$("#reset-columns").addEventListener("click",resetColumns);
  window.SamTable?.reportAction?.($("#export-csv"),'csv');window.SamTable?.reportAction?.($("#export-pdf"),'pdf');
  $("#export-pdf").addEventListener('click',exportPdf);
  $("#close-raw").addEventListener("click", () => $("#raw-dialog").close());
  $("#raw-dialog").addEventListener("close", () => { state.rawRequest++; const url=new URL(location.href);url.searchParams.delete("row_id");history.replaceState(null,"",url); });

  loadSources();
})();
