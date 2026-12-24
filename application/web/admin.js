"use strict";

(() => {
  const $ = (selector, root = document) => root.querySelector(selector);
  const state = { data: null, loading: false, pending: false, timer: null, open: new Set(), drafts: new Map() };
  const list = value => Array.isArray(value) ? value : [];
  const present = value => value !== null && value !== undefined && String(value).trim() !== "";
  const number = value => present(value) && Number.isFinite(Number(value)) ? Number(value).toLocaleString() : "—";
  const textValue = value => present(value) ? (typeof value === "object" ? JSON.stringify(value) : String(value)) : "Unknown";
  const words = value => String(value || "unknown").replace(/[_-]+/g, " ").replace(/^\w/, char => char.toUpperCase());
  const mutationsDisabled = () => !state.data || state.data.read_only || state.data.user?.role?.toLowerCase() !== "admin" || state.pending || state.data.active_run;

  const sourceEditsDisabled = () => !state.data?.can_edit_sources || state.pending || state.data?.active_run;

  function node(tag, className, text) {
    const element = document.createElement(tag);
    if (className) element.className = className;
    if (text !== null && text !== undefined) element.textContent = String(text);
    return element;
  }
  function append(parent, ...children) {
    children.filter(Boolean).forEach(child => parent.append(child));
    return parent;
  }
  function date(value) {
    if (!present(value)) return null;
    const parsed = new Date(value);
    return Number.isNaN(parsed.getTime()) ? null : parsed;
  }
  function formatDate(value) {
    const parsed = date(value);
    return parsed ? new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", year: "numeric", hour: "numeric", minute: "2-digit" }).format(parsed) : "Not recorded";
  }
  function time(value, empty = "Not recorded") {
    const parsed = date(value);
    if (!parsed) return node("span", "muted", empty);
    const element = node("time", "admin-timestamp", formatDate(value));
    element.dateTime = parsed.toISOString();
    element.title = parsed.toISOString();
    return element;
  }
  function badge(value, tone) {
    const key = String(value || "unknown").toLowerCase();
    const inferred = { healthy: "green", fresh: "green", current: "green", succeeded: "green", success: "green", completed: "green", failed: "red", error: "red", missing: "red", stale: "amber", partial: "amber", unavailable: "amber", warning: "amber", running: "blue", queued: "blue", pending: "blue" }[key] || "";
    return append(node("span", `pill ${tone === undefined ? inferred : tone}`), node("span", "status-dot"), document.createTextNode(words(value)));
  }
  function cell(value, className) {
    return append(node("td", className), value instanceof Node ? value : node("span", "", present(value) ? value : "—"));
  }
  function sourceLink(source, text, className = "") {
    const link = node("a", className, text);
    link.href = source.explorer_url || `/service/sources?${new URLSearchParams({ source: source.id })}`;
    link.target = "_blank";
    link.rel = "noopener noreferrer";
    link.title = `Explore ${source.label || source.id} in a new tab`;
    return link;
  }
  function feedback(message, error = false) {
    const target = $("#action-feedback");
    target.className = `notice admin-feedback${error ? " error-notice" : ""}`;
    target.setAttribute("role", error ? "alert" : "status");
    target.textContent = message;
    target.hidden = false;
  }
  async function api(path, options = {}) {
    const response = await fetch(path, { credentials: "same-origin", ...options, headers: { Accept: "application/json", ...(options.body ? { "Content-Type": "application/json", "X-Requested-With": "software-asset-manager" } : {}), ...options.headers } });
    if (!response.ok) {
      let message = `Request failed (${response.status}).`;
      try { const body = await response.json(); message = typeof body.error === "string" ? body.error : body.message || message; } catch (_) { /* Retain HTTP status for non-JSON errors. */ }
      if (response.status === 401) message = "Your session has expired. Sign in again, then refresh status.";
      const error = new Error(message);
      error.status = response.status;
      throw error;
    }
    return response.status === 204 ? null : response.json();
  }
  function schedule() {
    clearTimeout(state.timer);
    state.timer = setTimeout(() => load(), state.data?.active_run ? 3000 : 60000);
  }
  async function load(announce = false, forceSources = false) {
    if (state.loading) return;
    state.loading = true;
    $("#refresh-status").disabled = true;
    try {
      const [data, contracts] = await Promise.all([api("/service/api/status"), api("/service/api/endpoints")]);
      renderContracts(contracts);
      state.data = { ...data, connections: list(data.connections), runs: list(data.runs), stats: data.stats || {}, staging: data.staging || {} };
      $("#load-error").hidden = true;
      render(forceSources);
      if (announce) feedback("Status refreshed. This does not start a collection. Use Start live delta sync to check Entra for changes.");
    } catch (error) {
      $("#load-error").textContent = `Unable to load administration. ${error.message}`;
      $("#load-error").hidden = false;
      if (!state.data || error.status === 401 || error.status === 403) {
        state.data = null;
        $("#admin-content").hidden = true;
        $("#admin-metrics").replaceChildren(node("div", "loading-card", "Collection Service is unavailable. Use Refresh status to try again."));
        controls();
      }
    } finally {
      state.loading = false;
      $("#refresh-status").disabled = false;
      $("#admin-content").setAttribute("aria-busy", "false");
      schedule();
    }
  }
  async function mutate(path, method, body, message, onSuccess) {
    if (path.startsWith("/service/api/connections/") ? sourceEditsDisabled() : mutationsDisabled()) return;
    state.pending = true;
    controls();
    try {
      await api(path, { method, body: JSON.stringify(body) });
      if (onSuccess) onSuccess();
      feedback(message);
      await load(false, true);
    } catch (error) {
      feedback(error.message, true);
      if (error.status === 409) {
        if (method === "PATCH") state.drafts.delete(decodeURIComponent(path.split("/").pop()));
        await load(false, true);
      }
    } finally {
      state.pending = false;
      controls();
      schedule();
    }
  }
  function metric(label, value, note, tone = "") {
    return append(node("article", `metric ${tone}`), node("p", "metric-label", label), value instanceof Node ? append(node("div", "metric-value admin-metric-time"), value) : node("div", "metric-value", value), node("p", "metric-note", note));
  }
  function controls() {
    document.querySelectorAll("[data-mutation]").forEach(control => { control.disabled = Boolean((control.dataset.sourceEdit ? sourceEditsDisabled() : mutationsDisabled()) || control.dataset.unavailable === "true"); });
    $("#ingest-all").disabled = Boolean(mutationsDisabled() || !state.data?.connections.some(source => source.enabled));
    $("#import-portfolio").disabled = Boolean(mutationsDisabled() || !state.data?.portfolio_import?.can_import);
    $("#import-it").disabled = Boolean(mutationsDisabled() || !state.data?.it_import?.can_import);
  }
  function render(forceSources = false) {
    const data = state.data;
    const stats = data.stats;
    $("#read-only-banner").hidden = !data.read_only;
    $("#admin-content").hidden = false;
    $("#admin-metrics").replaceChildren(
      metric("Managed software assets", number(stats.software_assets), "Current imported portfolio"),
      metric("Entra application records", number(stats.application_records), "Latest ingested application evidence"),
      metric("Directory users", number(stats.directory_users), "Latest ingested user evidence"),
      metric("Last successful ingestion", time(stats.last_ingestion, "Not yet ingested"), data.active_run ? "An ingestion is currently running" : "Source evidence recorded in this app", "orange"),
    );
    $("#collection-title").textContent = data.mode || "Collector exports";
    const staging = $("#staging-status");
    staging.replaceChildren(badge(data.staging.configured ? "Staging configured" : "Staging not configured", data.staging.configured ? "blue" : "amber"), append(node("span", "small-label"), document.createTextNode("Staging prepared: "), time(data.staging.generated_at)));
    if (data.staging.error) staging.append(node("p", "admin-inline-error", data.staging.error));
    $("#portfolio-import-note").textContent = data.portfolio_import?.reason || (data.portfolio_import?.can_import ? "The staged inventory is ready to import." : "Stage compatible inventory and dashboard evidence to enable import.");
    $("#last-portfolio-import").textContent = `Last portfolio import: ${formatDate(stats.last_portfolio_import)}`;
    $("#it-import-note").textContent = data.it_import?.reason || "Stage an application landscape workbook to enable import.";
    $("#it-import-status").textContent = `${number(data.it_import?.application_count)} applications · Last imported: ${formatDate(data.it_import?.last_import)}`;
    const evidence = [
      ["Groups", stats.groups], ["Assignment rows", stats.assignment_rows], ["Provisioning jobs", stats.provisioning_jobs],
      ["Access packages", stats.access_packages], ["30-day sign-in events · report app scope", stats.sign_in_events_30d],
    ];
    $("#evidence-stats").replaceChildren(...evidence.map(([label, value]) => append(node("div", "admin-evidence-stat"), node("p", "small-label", label), node("p", "admin-evidence-value", number(value)))));
    $("#snapshot-count").textContent = `${number(stats.snapshot_count)} portfolio snapshots`;
    $("#source-health-summary").replaceChildren(badge(`${number(stats.enabled_sources)} enabled`, "blue"), badge(`${number(stats.stale_sources)} stale`, stats.stale_sources > 0 ? "amber" : ""), badge(`${number(stats.failed_sources)} failed`, stats.failed_sources > 0 ? "red" : ""));
    // A background refresh must not replace an input while the administrator is editing it.
    if (forceSources || !document.activeElement?.closest(".admin-source-form")) renderSources(data.connections);
    renderRuns(data.runs);
    $("#status-checked").replaceChildren(document.createTextNode("Status checked: "), time(data.checked_at));
    controls();
    window.SourceDependencies?.refresh(data);
  }
  function renderContracts(data) {
    $("#service-ownership").replaceChildren(...list(data.ownership).map(group => {
      const item = append(node("article", "service-owner"), node("h3", "", group.owner), node("p", "small-label", `Current schema: ${group.schema} · Planned schema: ${group.target_schema}`));
      const tables = node("ul");
      list(group.tables).forEach(table => tables.append(node("li", "admin-code", table)));
      return append(item, tables);
    }));
    $("#service-endpoints").replaceChildren(...list(data.sources).map(source => {
      const item = append(node("article", "service-contract"), node("h3", "", `${source.id} · ${source.upstream}`), node("p", "admin-code", `${source.collection} → ${source.key}`), node("p", "", source.shaping));
      const link = node("a", "text-button", source.api);
      link.href = source.api; link.target = "_blank"; link.rel = "noopener noreferrer";
      item.append(link);
      list(source.graph_endpoints).forEach(endpoint => item.append(node("p", "admin-code", `Graph ${endpoint}`)));
      return item;
    }));
  }
  function sourceDetails(source) {
    const content = node("div", "admin-source-detail-grid");
    const evidence = node("div", "admin-source-evidence");
    const metadata = node("dl", "admin-metadata");
    const items = source.tenant ? [
      ["Workspace", source.tenant], ["Collection", source.shape.collection], ["Identity key", source.shape.key],
      ["Collection status", source.collection_status], ["Last successful collection", formatDate(source.last_success_at)],
      ["Prerequisites", source.dependencies.join(', ') || 'Directory source'],
    ] : [
      ["Connection", source.origin || source.kind], ["Export file", source.file],
      ["Evidence observed", formatDate(source.observed_at)], ["File modified", formatDate(source.file_modified_at)],
      ["Last attempt", formatDate(source.last_attempt_at)], ["App ingestion state", words(source.state)],
      ["Collection status", source.collection_status === "NotApplicable" ? "Not applicable" : words(source.collection_status)],
      ["Observed SHA-256", source.source_sha256], ["Ingested SHA-256", source.ingested_sha256],
    ];
    items.forEach(([label, value]) => metadata.append(append(node("div", "admin-metadata-row"), node("dt", "", label), node("dd", label.includes("SHA") || label === "Export file" ? "admin-code" : "", textValue(value)))));
    evidence.append(metadata, sourceLink(source, "Explore raw records and export CSV ↗", "text-button admin-source-raw-link"));
    if (source.kind === "workbook") {
      const matches = source.metrics?.matches_imported_workbook;
      evidence.append(append(node("div", "admin-workbook-match"), badge(matches === true ? "Workbook matches imported portfolio" : matches === false ? "Workbook differs from imported portfolio source" : "Workbook match not yet known", matches === true ? "green" : matches === false ? "amber" : "")));
    }
    if (source.changed_since_ingestion === true) evidence.append(node("p", "admin-source-warning", "The observed export differs from the last ingested evidence. Ingest this source to update its recorded evidence."));
    if (source.error) evidence.append(node("p", "admin-inline-error", source.error));
    const warnings = list(source.warnings);
    if (warnings.length) {
      const wrapper = append(node("div", "admin-source-warnings"), node("h3", "", "Collection warnings"));
      const warningList = node("ul");
      warnings.forEach(warning => warningList.append(node("li", "", textValue(warning))));
      evidence.append(append(wrapper, warningList));
    }
    const metrics = Object.entries(source.metrics || {}).filter(([key]) => key !== "matches_imported_workbook");
    if (metrics.length) {
      const details = append(node("details", "admin-source-metrics"), node("summary", "", "Collected source measures"));
      const measures = node("dl", "admin-metadata");
      metrics.forEach(([label, value]) => measures.append(append(node("div", "admin-metadata-row"), node("dt", "", words(label)), node("dd", "", typeof value === "number" ? number(value) : textValue(value)))));
      evidence.append(append(details, measures));
    }
    if (source.tenant) {
      const shaping=append(node('div','admin-source-evidence'),node('h3','','Collection shaping'),node('p','',source.shape.shaping || source.shape.mode || 'Live tenant collection'));
      list(source.shape.graph_endpoints).forEach(endpoint=>shaping.append(node('p','admin-code',endpoint)));
      content.append(evidence,shaping);
    } else content.append(evidence, connectionForm(source));
    return content;
  }
  function connectionForm(source) {
    const form = node("form", "admin-source-form");
    form.setAttribute("aria-label", `Settings for ${source.label}`);
    form.append(node("h3", "", "Source settings"), node("p", "small-label", "Control ingestion and the maximum age of collected evidence."));
    const draft = state.drafts.get(source.id) || { version: source.version, enabled: source.enabled, freshness_hours: source.freshness_hours };
    const enabled = node("input");
    enabled.type = "checkbox";
    enabled.checked = Boolean(draft.enabled);
    enabled.name = "enabled";
    enabled.dataset.mutation = "";
    enabled.dataset.sourceEdit = "true";
    const enabledLabel = append(node("label", "admin-checkbox"), enabled, node("span", "", "Include in source ingestion"));
    const freshness = node("input");
    freshness.type = "number";
    freshness.min = "1";
    freshness.max = "8760";
    freshness.step = "1";
    freshness.required = true;
    freshness.value = present(draft.freshness_hours) ? String(draft.freshness_hours) : "";
    freshness.name = "freshness_hours";
    freshness.dataset.mutation = "";
    freshness.dataset.sourceEdit = "true";
    const freshnessLabel = append(node("label", "form-field"), node("span", "", "Freshness threshold (hours)"), freshness);
    const save = node("button", "button button-quiet", "Save settings");
    save.type = "submit";
    save.dataset.mutation = "";
    save.dataset.sourceEdit = "true";
    const ingest = node("button", "button button-primary", "Ingest this source");
    ingest.type = "button";
    ingest.dataset.mutation = "";
    ingest.dataset.unavailable = String(!source.enabled || source.live_delta);
    if (source.live_delta) { ingest.textContent="Use live delta sync"; ingest.title="This source has transitioned to live Graph collection."; }
    if (!source.enabled) ingest.title = "Enable and save this source before ingestion.";
    ingest.addEventListener("click", () => mutate("/service/api/ingest", "POST", { source_id: source.id }, `Ingestion started for ${source.label}. Follow its result in ingestion history.`));
    form.addEventListener("input", () => state.drafts.set(source.id, { version: draft.version, enabled: enabled.checked, freshness_hours: freshness.value }));
    form.addEventListener("submit", event => {
      event.preventDefault();
      if (!form.reportValidity()) return;
      mutate(`/service/api/connections/${encodeURIComponent(source.id)}`, "PATCH", { version: draft.version, enabled: enabled.checked, freshness_hours: Number(freshness.value) }, `${source.label} settings saved.`, () => state.drafts.delete(source.id));
    });
    form.append(enabledLabel, freshnessLabel, append(node("div", "admin-source-actions"), save));
    if (!source.live_delta) {
      const initial = append(node("details", "legacy-source-import"), node("summary", "", "Initial seed import"), ingest);
      form.append(initial);
    }
    form.append(node("p", "admin-form-note", `Freshness is measured from ${source.kind === "workbook" ? "file modification" : "source collection completion"}. Current threshold: ${number(source.freshness_hours)} hours.`));
    return form;
  }
  function renderSources(sources) {
    const table=$('.admin-source-table'), key=`collector:${window.SamCollector?.code||'DSUS'}:sources`;
    const columns=[
      {key:'label',label:'Source',get:source=>source.label||source.id},
      {key:'health',label:'Health',get:source=>source.enabled?source.health:'Disabled'},
      {key:'record_count',label:'Records',type:'number',get:source=>source.record_count},
      {key:'source_completed_at',label:'Source collected / updated',type:'date',get:source=>source.kind==='workbook'?source.file_modified_at:source.source_completed_at},
      {key:'last_success_at',label:'Last successful ingestion',type:'date',get:source=>source.last_success_at},
      {key:'actions',label:'Source details',sortable:false,filterable:false,get:()=>''},
    ];
    const shown=window.SamTable?.configure(key,columns,sources,()=>renderSources(sources))||sources;
    const rows = $("#source-rows");
    rows.replaceChildren();
    shown.forEach((source, index) => {
      const open = state.open.has(source.id);
      const detailsId = `source-details-${index}`;
      const title = append(node("div", "admin-source-title"), sourceLink(source, source.label || source.id), node("p", "cell-secondary", source.origin || words(source.kind)));
      const health = append(node("div", "admin-source-health"), badge(source.enabled ? source.health : "Disabled", source.health === 'Complete' ? 'green' : undefined));
      if (source.changed_since_ingestion === true) health.append(node("span", "admin-changed-label", "New export observed"));
      const expand = node("button", "text-button admin-expand", open ? "Hide details" : "View details");
      expand.type = "button";
      expand.setAttribute("aria-expanded", String(open));
      expand.setAttribute("aria-controls", detailsId);
      expand.setAttribute("aria-label", `${open ? "Hide" : "View"} details for ${source.label || source.id}`);
      const sourceTime = source.kind === "workbook" ? append(node("div"), time(source.file_modified_at), node("p", "cell-secondary", "File modified")) : time(source.source_completed_at);
      const records=sourceLink(source, number(source.record_count), "admin-source-record-link");
      const summary=source.report_summary;
      const recordCell=source.id==='m365' && summary?append(node('div'),records,node('p','cell-secondary',`${number(summary.user_profiles)} user profiles · ${number(summary.subscriptions)} subscriptions`)):records;
      const row = append(node("tr", "admin-source-row"), cell(title), cell(health), cell(recordCell, "cell-number"), cell(sourceTime), cell(time(source.last_success_at, "Never ingested")), cell(expand));
      const detailRow = node("tr", "admin-source-detail-row");
      detailRow.id = detailsId;
      detailRow.hidden = !open;
      const detailCell = node("td");
      detailCell.colSpan = 6;
      detailCell.append(sourceDetails(source));
      detailRow.append(detailCell);
      expand.addEventListener("click", () => {
        const show = detailRow.hidden;
        detailRow.hidden = !show;
        if (show) state.open.add(source.id); else state.open.delete(source.id);
        expand.textContent = show ? "Hide details" : "View details";
        expand.setAttribute("aria-expanded", String(show));
        expand.setAttribute("aria-label", `${show ? "Hide" : "View"} details for ${source.label || source.id}`);
      });
      rows.append(row, detailRow);
    });
    $("#source-empty").hidden = sources.length > 0;
    $(".admin-source-scroll").hidden = sources.length === 0;
    $("#source-count").textContent = `${number(shown.length)} of ${number(sources.length)} sources · ${number(sources.filter(source => source.enabled).length)} enabled`;
    window.SamTable?.attach(table,key);
    // Details belong to their source; never sort/filter them as independent records.
    rows.querySelectorAll('.admin-source-detail-row td').forEach(cell=>{cell.hidden=false;});
    if(!window.SamCollector?.target)controls();
  }
  function renderRuns(runs) {
    const shown = runs.slice(0, 100);
    $("#run-rows").replaceChildren(...shown.map(run => {
      const source = append(node("div", "admin-run-source"), node("strong", "", run.source_label || (run.kind === "portfolio_import" ? "Portfolio import" : run.source_id || "Enabled sources")), node("p", "cell-secondary", words(run.kind)));
      return append(node("tr"), cell(source), cell(badge(run.status)), cell(time(run.started_at)), cell(time(run.completed_at, run.status?.toLowerCase() === "running" ? "In progress" : "Not recorded")), cell(number(run.record_count), "cell-number"), cell(run.actor, "admin-run-actor"), cell(run.message, "admin-run-message"));
    }));
    $("#run-empty").hidden = shown.length > 0;
    $("#run-table-wrap").hidden = shown.length === 0;
    $("#run-count").textContent = shown.length ? `Showing ${number(shown.length)} most recent runs` : "No runs recorded";
    const runStatus = $("#run-status");
    runStatus.className = `pill ${state.data.active_run ? "blue" : ""}`;
    runStatus.textContent = state.data.active_run ? "Ingestion running" : "No active ingestion";
  }
  function updateTenant(data) {
    const version=JSON.stringify([data.supported_sources,data.retained,data.shaping,data.contracts]);
    if(state.tenantVersion===version)return;
    state.tenantVersion=version;
    const sources=window.SamCollector.sourceCatalog(data).sources;
    const records=id=>sources.find(source=>source.id===id)?.record_count;
    const successful=sources.filter(source=>['Complete','Completed','Succeeded'].includes(source.health));
    const failed=sources.filter(source=>source.error);
    $('#admin-metrics').replaceChildren(
      metric('Entra application records',number(records('enterprise')),'Accepted tenant application evidence'),
      metric('Directory users',number(records('users')),'Accepted tenant user evidence'),
      metric('Directory groups',number(records('groups')),'Accepted tenant group evidence'),
      metric('Sources with errors',number(failed.length),'Previously accepted evidence is retained',failed.length?'orange':''));
    const report=(data.retained||[]).find(source=>source.id==='m365')?.report_summary;
    const reportCount=(id,value)=>report.capabilities?.some(cap=>cap.id===id&&cap.status==='Available')?value:null;
    const evidence=report?[['Exchange',reportCount('exchange',report.exchange)],['OneDrive',reportCount('onedrive',report.onedrive)],['Teams',reportCount('teams',report.teams)],['License subscriptions',reportCount('licensing',report.subscriptions)]]:[['Assignments',records('assignments')],['Provisioning',records('provisioning')],['Access packages',records('packages')],['Application activity',records('access')]];
    $('#evidence-stats').replaceChildren(...evidence.map(([label,value])=>append(node('div','admin-evidence-stat'),node('p','small-label',label),node('p','admin-evidence-value',number(value)))));
    $('#snapshot-count').textContent=`${window.SamCollector.code} · Accepted evidence`;
    $('#source-health-summary').replaceChildren(badge(`${successful.length} complete`,'green'),badge(`${failed.length} with errors`,failed.length?'red':''));
    $('#collection-title').textContent=`${window.SamCollector.code} · Live tenant collection`;
    $('#staging-status').replaceChildren(node('span','small-label','Dependencies reflect the selected tenant’s collection contracts.'));
    renderSources(sources);
  }
  window.SamSourceHealth={updateTenant};
  if(window.SamCollector?.target){if(window.SamCollector.latest)updateTenant(window.SamCollector.latest);return;}
  $("#refresh-status").addEventListener("click", () => load(true));
  $("#ingest-all").addEventListener("click", () => mutate("/service/api/ingest", "POST", { source_id: null }, "Source ingestion started. Follow its result in ingestion history."));
  $("#import-portfolio").addEventListener("click", () => mutate("/api/platform/import-portfolio", "POST", {}, "Portfolio import started. Follow its result in ingestion history."));
  $("#import-it").addEventListener("click", () => mutate("/api/platform/import-it", "POST", {}, "IT landscape import started. Follow its result in ingestion history."));
  document.addEventListener("visibilitychange", () => { if (!document.hidden) load(); });
  load();
})();

// Accessible service tabs keep each operational task on one panel.
(() => {
  const tabs = [...document.querySelectorAll('[role="tab"][data-service-tab]')];
  if (!tabs.length) return;
  function activate(key, focus = false) {
    if (!tabs.some(tab => tab.dataset.serviceTab === key)) key = 'collection';
    for (const tab of tabs) {
      const active = tab.dataset.serviceTab === key;
      tab.setAttribute('aria-selected', String(active)); tab.tabIndex = active ? 0 : -1;
      document.getElementById(tab.getAttribute('aria-controls')).hidden = !active;
      if (active && focus) tab.focus();
    }
    document.getElementById('service-run-context').hidden = !['collection','changes'].includes(key);
    document.getElementById('admin-metrics').hidden = key !== 'sources';
    history.replaceState(null, '', '#'+key);
    // The map measures its canvas; a hidden panel has no usable dimensions.
    window.dispatchEvent(new Event('resize'));
  }
  document.addEventListener('click', event => {
    const target = event.target.closest('[data-service-tab]');
    if (target) activate(target.dataset.serviceTab, true);
  });
  for (const tab of tabs) tab.addEventListener('keydown', event => {
    const index=tabs.indexOf(tab);
    const next=event.key==='ArrowRight' ? (index+1)%tabs.length : event.key==='ArrowLeft' ? (index+tabs.length-1)%tabs.length : event.key==='Home' ? 0 : event.key==='End' ? tabs.length-1 : -1;
    if(next>=0){event.preventDefault();activate(tabs[next].dataset.serviceTab,true);}
  });
  document.addEventListener('service:tab', event => activate(event.detail));
  window.addEventListener('hashchange', () => activate(location.hash.slice(1)));
  activate(location.hash.slice(1));
})();
