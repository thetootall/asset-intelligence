"use strict";

(() => {
  const $ = (selector, root = document) => root.querySelector(selector);
  const list = value => Array.isArray(value) ? value : [];
  const present = value => value !== null && value !== undefined && String(value).trim() !== "";
  const numeric = value => present(value) && typeof value !== "boolean" && Number.isFinite(Number(value)) ? Number(value) : null;
  const number = value => numeric(value) === null ? "—" : numeric(value).toLocaleString();
  const valueText = value => present(value) ? (typeof value === "object" ? JSON.stringify(value) : String(value)) : "—";
  const state = { data: null, rows: [], page: 1, pageSize: 50, sort: "name", direction: 1, loading: false, queued: false, detailId: null, detailToken: 0, deepLinkHandled: false, saving: false, toastTimer: null, connections: null, connectionsError: null };
  const canEdit = () => !!state.data && !state.data.read_only && state.data.permissions?.includes("portfolio.write");
  const management = row => ({ technical_owner: "", review_status: "Unreviewed", criticality: "Unknown", next_review_date: "", notes: "", ...row.management });
  const source = row => row.source || {};
  const appName = row => source(row).display_name || source(row).service_principal_id || "Unnamed application";
  const bool = value => value === true ? "Yes" : value === false ? "No" : "—";
  const parsedDate = value => { if (!present(value)) return null; const parsed = new Date(value); return Number.isNaN(parsed.getTime()) ? null : parsed; };
  const formatDate = (value, dateOnly = false) => { if (!dateOnly && /^\d{4}-\d{2}-\d{2}[T ]/.test(String(value)) && !/(Z|[+-]\d{2}:?\d{2})$/i.test(String(value))) return `${String(value).replace("T", " ")} (source time; zone not recorded)`; const parsed = dateOnly && /^\d{4}-\d{2}-\d{2}$/.test(String(value)) ? new Date(`${value}T12:00:00`) : parsedDate(value); return parsed ? new Intl.DateTimeFormat(undefined, { year: "numeric", month: "short", day: "numeric", ...(dateOnly ? {} : { hour: "numeric", minute: "2-digit" }) }).format(parsed) : "—"; };
  const fieldDate = value => { const parsed = parsedDate(value); return parsed ? parsed.toISOString().slice(0, 10) : ""; };
  const today = () => { const date = new Date(); return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`; };

  function node(tag, className, text) {
    const element = document.createElement(tag);
    if (className) element.className = className;
    if (text !== null && text !== undefined) element.textContent = String(text);
    return element;
  }
  function append(parent, ...children) { children.filter(Boolean).forEach(child => parent.append(child)); return parent; }
  function badge(text, tone = "") { return append(node("span", `pill ${tone}`), node("span", "status-dot"), document.createTextNode(text)); }
  function cell(value, className) { return append(node("td", className), value instanceof Node ? value : node("span", "", valueText(value))); }
  function textButton(text, action, className = "text-button") { const button = node("button", className, text); button.type = "button"; button.addEventListener("click", action); return button; }
  function newTabLink(label, href, className = "") { if (!href) return node("span", className, label); const link = node("a", className, label); link.href = href; link.target = "_blank"; link.rel = "noopener noreferrer"; return link; }
  function portal(type, id, tenant) { return window.EntraLinks?.href(type, id, tenant) || null; }
  function objectLink(type, id, tenant, label, className = "") { return newTabLink(label, `/objects?${new URLSearchParams({ type, id: id || "", tenant: tenant || "" })}`, className); }
  function sourceLink(sourceId, id, label = "View source data", collection) { const collections = { enterprise: "Resources", groups: "Resources", governance: "Resources", provisioning: "Resources", assignments: "Records", access: "Records", users: "Users", packages: "Packages" }; return newTabLink(label, `/service/sources?${new URLSearchParams({ source: sourceId, collection: collection || collections[sourceId] || "", q: id || "" })}`, "it-source-link"); }
  function detailsList(entries) {
    const dl = node("dl", "source-details");
    entries.forEach(([label, value]) => append(dl, append(node("div", "source-detail"), node("dt", "", label), append(node("dd"), value instanceof Node ? value : document.createTextNode(valueText(value))))));
    return dl;
  }
  function evidenceSection(title, entries) { return append(node("section", "it-evidence-section"), node("h3", "", title), detailsList(entries)); }
  function toast(message) { clearTimeout(state.toastTimer); $("#toast").textContent = message; $("#toast").hidden = false; state.toastTimer = setTimeout(() => { $("#toast").hidden = true; }, 6500); }

  async function api(path, options = {}) {
    const response = await fetch(path, { credentials: "same-origin", ...options, headers: { Accept: "application/json", ...(options.body ? { "Content-Type": "application/json", "X-Requested-With": "software-asset-manager" } : {}), ...options.headers } });
    if (!response.ok) {
      let message = `Request failed (${response.status}).`;
      try { const body = await response.json(); message = typeof body.error === "string" ? body.error : body.message || message; } catch (_) { /* Preserve HTTP status. */ }
      if (response.status === 401) message = "Your session has expired. Sign in again, then refresh this workspace.";
      if (response.status === 403) message = "Your account cannot perform this action. A portfolio role is required to view this workspace; editors and administrators can save reviews.";
      if (response.status === 409) message = "This application changed while you were reviewing it. Reopen its details to load the latest record before saving.";
      const error = new Error(message); error.status = response.status; throw error;
    }
    return response.status === 204 ? null : response.json();
  }

  function attention(row) {
    const s = source(row), m = management(row), flags = [];
    if (s.owner_count === 0) flags.push({ key: "no-owner", label: "No owners", tone: "amber" });
    if (!present(s.access_collection_status) || /unknown|unavailable/i.test(s.access_collection_status)) flags.push({ key: "access-unknown", label: "Activity evidence unavailable", tone: "" });
    const expiry = parsedDate(s.certificate_earliest_expiry);
    if (expiry && expiry.getTime() <= Date.now() + 30 * 86400000) flags.push({ key: "certificate", label: expiry.getTime() < Date.now() ? "Certificate expired" : "Certificate due", tone: "amber" });
    if (list(s.warnings).length) flags.push({ key: "warnings", label: "Workbook warning", tone: "amber" });
    if (row.source_present_in_latest === false) flags.push({ key: "missing", label: "Absent from source", tone: "amber" });
    if (m.next_review_date && m.next_review_date.slice(0, 10) <= today()) flags.push({ key: "review-due", label: "Review due", tone: "amber" });
    if (!list(row.linked_assets).length) flags.push({ key: "unlinked", label: "No portfolio link", tone: "" });
    return flags;
  }

  function renderMetrics() {
    const rows = state.rows, current = rows.filter(row => row.source_present_in_latest !== false);
    const enabledKnown = current.filter(row => typeof source(row).enabled === "boolean");
    const ownerKnown = current.filter(row => numeric(source(row).owner_count) !== null);
    const reviewed = current.filter(row => management(row).review_status === "Reviewed");
    const stats=state.data.stats||{}, remote=state.data.paged;
    const total=remote?stats.current_applications:current.length;
    const metrics = [
      ["Technical applications", total, `${number((remote?stats.applications:rows.length)-total)} retained outside the latest source`, ""],
      ["Enabled in Entra", remote?stats.enabled:enabledKnown.filter(row=>source(row).enabled).length, `${number(total-(remote?stats.enabled_known:enabledKnown.length))} with unknown enabled state`, "green"],
      ["No recorded owners", remote?stats.no_entra_owner:ownerKnown.filter(row=>source(row).owner_count===0).length, `Owner counts known for ${number(remote?stats.owner_known:ownerKnown.length)} applications`, "orange"],
      ["Technical reviews complete", remote?stats.reviewed:reviewed.length, `${number(total-(remote?stats.reviewed:reviewed.length))} awaiting a completed review`, ""],
    ];
    $("#it-metrics").replaceChildren(...metrics.map(([label, count, note, tone]) => append(node("article", `metric ${tone}`), node("div", "metric-label", label), node("div", "metric-value", number(count)), node("p", "metric-note", note))));
    const coverage = [
      ["Linked to portfolio", remote?stats.linked_to_portfolio:current.filter(row=>list(row.linked_assets).length).length],
      ["Effective assignment counts available", remote?stats.assignments_known:current.filter(row=>numeric(source(row).effective_user_assignments)!==null).length],
      ["Provisioning job counts available", remote?stats.provisioning_known:current.filter(row=>numeric(source(row).provisioning_job_count)!==null).length],
      ["Certificate expiry recorded", remote?stats.certificate_known:current.filter(row=>parsedDate(source(row).certificate_earliest_expiry)).length],
    ];
    $("#it-coverage").replaceChildren(...coverage.map(([label, count]) => append(node("div", "it-coverage-row"), node("span", "", label), node("strong", "", `${number(count)} / ${number(total)}`))));
  }

  function renderSnapshot() {
    const snapshot = state.data.snapshot, metadata = snapshot?.metadata || {};
    const completed = metadata.source_completed_at;
    const summary = $("#snapshot-summary"); summary.replaceChildren();
    if (snapshot) {
      append(summary, node("strong", "", metadata.basis || metadata.workbook_name || "Imported application landscape"), document.createTextNode(` · Accepted ${formatDate(snapshot.imported_at)}`));
      const date = parsedDate(completed);
      if (date) { const age = Math.max(0, Math.floor((Date.now() - date.getTime()) / 86400000)); append(summary, node("span", "it-source-status", ` · Source evidence dated ${formatDate(completed, true)} (${age === 0 ? "today" : `${age} days old`})`)); }
      else append(summary, node("span", "it-source-status", " · Collection completion time not recorded"));
    } else summary.textContent = "No accepted Entra application evidence is available. Collect enterprise applications from Collection Service.";
    const entries = [["Evidence basis", metadata.basis || "Imported workbook"], ["Workbook", metadata.workbook_name], ["Workbook SHA-256", metadata.workbook_sha256], ["Source completed", formatDate(metadata.source_completed_at)], ["Workbook created", formatDate(metadata.workbook_metadata?.created)], ["Workbook modified", formatDate(metadata.workbook_metadata?.modified)], ["Bundle generated", formatDate(metadata.generated_at)], ["Imported into app", formatDate(snapshot?.imported_at)], ["Date semantics", metadata.date_semantics], ["Snapshot ID", snapshot?.id]];
    $("#snapshot-details").replaceChildren(...detailsList(entries).children);
    $("#snapshot-footer").textContent = snapshot ? `${metadata.basis || "IT snapshot"} accepted ${formatDate(snapshot.imported_at)} · ${number(state.data.paged?state.data.stats.applications:state.rows.length)} technical records` : "Awaiting accepted Entra application evidence";
  }

  function fillSsoFilter() {
    const select = $("#sso-filter"), chosen = select.value;
    const values = [...new Set(state.data.paged?state.data.stats.sso_modes:state.rows.map(row => source(row).sso_mode).filter(present))].sort((a, b) => String(a).localeCompare(String(b)));
    select.replaceChildren(new Option("All SSO modes", "all"), ...values.map(value => new Option(value, value)), new Option("Unknown", "__unknown"));
    select.value = [...select.options].some(option => option.value === chosen) ? chosen : "all";
  }

  function sortValue(row) {
    const s = source(row);
    return { name: appName(row), enabled: typeof s.enabled === "boolean" ? Number(s.enabled) : null, sso: present(s.sso_mode) ? s.sso_mode : null, owners: numeric(s.owner_count), users: numeric(s.effective_user_assignments), review: management(row).review_status }[state.sort];
  }
  function filteredRows() {
    if(window.SamTable?.publisherFilter("entra"))$("#hide-microsoft").checked=false;
    const query = $("#search").value.trim().toLocaleLowerCase();
    const enabled = $("#enabled-filter").value, sso = $("#sso-filter").value, review = $("#review-filter").value, signal = $("#attention-filter").value;
    const rows = state.data?.paged?state.rows:state.rows.filter(row => {
      const s = source(row), m = management(row);
      if ($("#hide-microsoft").checked && row.microsoft_first_party) return false;
      if (query && ![s.display_name, s.service_principal_id, s.app_id, s.publisher, s.tenant_id, m.technical_owner, ...list(s.owner_display_names), ...list(row.linked_assets).map(asset => asset.name)].filter(present).join(" ").toLocaleLowerCase().includes(query)) return false;
      if (enabled !== "all" && (enabled === "unknown" ? typeof s.enabled === "boolean" : String(s.enabled) !== enabled)) return false;
      if (sso !== "all" && (sso === "__unknown" ? present(s.sso_mode) : s.sso_mode !== sso)) return false;
      if (review !== "all" && m.review_status !== review) return false;
      return signal === "all" || attention(row).some(flag => flag.key === signal);
    }).sort((a, b) => {
      const x = sortValue(a), y = sortValue(b);
      if (x === null && y !== null) return 1;
      if (x !== null && y === null) return -1;
      const compare = typeof x === "number" && typeof y === "number" ? x - y : String(x ?? "").localeCompare(String(y ?? ""), undefined, { numeric: true, sensitivity: "base" });
      return compare * state.direction || appName(a).localeCompare(appName(b)) || a.id.localeCompare(b.id);
    });
    return window.SamTable?.configure("entra",[['name','Application',appName],['publisher','Publisher',r=>source(r).publisher,'text'],['enabled','Enabled',r=>source(r).enabled,'boolean'],['sso','SSO',r=>source(r).sso_mode],['owners','Owners',r=>source(r).owner_count,'number'],['users','Assigned users',r=>source(r).effective_user_assignments,'number'],['provisioning','Provisioning',r=>source(r).provisioning_status],['portfolio','Portfolio links',r=>list(r.linked_assets).length,'number'],['review','Review',r=>management(r).review_status],['attention','Attention',r=>attention(r).map(f=>f.label).join(', ')]].map(([key,label,get,type])=>({key,label,get,type,...(key==='publisher'?{firstParty:r=>r.microsoft_first_party===true}:{})})),rows,()=>{state.page=1;reloadPage();},!!state.data?.paged)||rows;
  }

  function renderTable() {
    const filtered = filteredRows(), total=state.data?.paged?state.data.total:filtered.length, pages = Math.max(1, Math.ceil(total / state.pageSize));
    state.page = Math.min(Math.max(1, state.page), pages);
    const start = (state.page - 1) * state.pageSize;
    $("#application-rows").replaceChildren(...(state.data?.paged?filtered:filtered.slice(start, start + state.pageSize)).map(row => {
      const s = source(row), m = management(row);
      const title = append(node("div"), newTabLink(appName(row), portal("application", s.service_principal_id, s.tenant_id), "asset-name it-entra-name"), node("div", "cell-secondary it-application-identity", s.service_principal_id || row.id), textButton("Details & people →", () => openApplication(row.id), "text-button it-open-details"));
      const enabled = typeof s.enabled === "boolean" ? badge(s.enabled ? "Enabled" : "Disabled", s.enabled ? "green" : "") : node("span", "muted", "—");
      const owners = append(node("div"), node("span", "cell-number", number(s.owner_count)), m.technical_owner ? node("div", "cell-secondary", m.technical_owner) : null);
      const provisioning = append(node("div"), node("span", "", s.provisioning_status || "—"), numeric(s.provisioning_job_count) !== null ? node("div", "cell-secondary", `${number(s.provisioning_job_count)} jobs`) : null);
      const review = append(node("div", "it-review-cell"), badge(m.review_status, m.review_status === "Reviewed" ? "green" : m.review_status === "Exception" ? "amber" : m.review_status === "In progress" ? "blue" : ""), m.next_review_date ? node("div", "cell-secondary", `Review ${formatDate(m.next_review_date, true)}`) : null);
      const signals = attention(row), flags = node("div", "it-signal-list");
      signals.slice(0, 2).forEach(signal => flags.append(badge(signal.label, signal.tone)));
      if (signals.length > 2) { const extra = node("span", "pill", `+${signals.length - 2}`); extra.title = signals.slice(2).map(signal => signal.label).join(", "); flags.append(extra); }
      if (!signals.length) flags.append(node("span", "muted", "—"));
      const links = list(row.linked_assets);
      const linked = append(node("div"), node("span", "cell-number", number(links.length)), links.some(asset => asset.mapping_status === "Candidate") ? node("div", "cell-secondary", "Includes candidate") : null);
      const tr = append(node("tr"), cell(title), cell(s.publisher), cell(enabled), cell(s.sso_mode), cell(owners), cell(number(s.effective_user_assignments), "cell-number"), cell(provisioning), cell(linked), cell(review), cell(flags));
      tr.dataset.applicationId = row.id;
      return tr;
    }));
    $("#result-count").textContent = `${number(total)} of ${number(state.data.paged?state.data.stats.applications:state.rows.length)} applications`;
    $("#application-empty").hidden = filtered.length > 0;
    $("#application-table-wrap").hidden = false;
    $("#empty-title").textContent = state.rows.length ? "No applications match" : "No Entra applications available";
    $("#empty-description").textContent = state.rows.length ? "Change your search or filters to see more applications." : "Run enterprise collection from Collection Service to populate this workspace.";
    $("#page-range").textContent = total ? `Showing ${number(start + 1)}–${number(Math.min(start + state.pageSize, total))} of ${number(total)}` : "Showing 0 applications";
    $("#page-status").textContent = `Page ${state.page} of ${pages}`;
    $("#previous-page").disabled = state.page === 1;
    $("#next-page").disabled = state.page === pages;
    document.querySelectorAll("[data-sort-column]").forEach(th => {
      const selected = th.dataset.sortColumn === state.sort;
      th.setAttribute("aria-sort", selected ? state.direction === 1 ? "ascending" : "descending" : "none");
      if($(".sort-indicator", th)) $(".sort-indicator", th).textContent = selected ? state.direction === 1 ? "↑" : "↓" : "";
    });
    window.SamTable?.attach($("#application-rows").closest("table"),"entra");
  }

  function pageQuery(){
    if(window.SamTable?.publisherFilter("entra"))$("#hide-microsoft").checked=false;
    const table=window.SamTable?.query("entra")||{};
    return new URLSearchParams({search:$("#search").value.trim(),enabled:$("#enabled-filter").value||"all",sso:$("#sso-filter").value||"all",review:$("#review-filter").value||"all",attention:$("#attention-filter").value||"all",hide_microsoft:$("#hide-microsoft").checked,filters:JSON.stringify(table.filters||[]),sort:table.sort||state.sort,direction:table.sort?table.direction:(state.direction===1?"asc":"desc"),offset:(state.page-1)*state.pageSize,limit:state.pageSize});
  }
  function reloadPage(){if(state.data?.paged)load();else renderTable();}
  async function load(announce = false) {
    if (state.loading) {state.queued=true;return;}
    const query=pageQuery().toString();
    state.loading = true; $("#refresh").disabled = true;
    try {
      const data = await api("/api/it/bootstrap?"+query);
      if(query!==pageQuery().toString()){state.queued=true;return;}
      if(data.paged&&state.page>1&&!data.applications.length){state.page=Math.max(1,Math.ceil(data.total/state.pageSize));state.queued=true;return;}
      state.data = data; state.rows = list(data.applications);
      $("#admin-link").hidden = data.user?.role?.toLowerCase() !== "admin";
      $("#read-only-banner").hidden = canEdit();
      $("#read-only-banner").textContent = data.read_only ? "READ-ONLY MODE · Technical reviews cannot be changed." : "VIEWER ACCESS · You can inspect technical evidence and export reports. Editing reviews requires an editor or administrator role.";
      $("#load-error").hidden = true; $("#it-content").hidden = false;
      renderMetrics(); renderSnapshot(); fillSsoFilter(); renderTable();
      $("#export").href="/api/it/report.csv?"+pageQuery();
      if (announce) toast("IT workspace refreshed from the latest imported snapshot.");
      if (!state.deepLinkHandled) { state.deepLinkHandled = true; const query=new URLSearchParams(location.search),sp=query.get("service_principal"),tenant=query.get("tenant"); const match=sp&&tenant?state.rows.find(row=>String(source(row).service_principal_id).toLowerCase()===sp.toLowerCase()&&String(source(row).tenant_id||source(row).tenant).toLowerCase()===tenant.toLowerCase()):null; const id=match?.id||query.get("application")||(sp&&tenant?`entra:${tenant.toLowerCase()}:${sp.toLowerCase()}`:null); if(id)openApplication(id); }
    } catch (error) {
      $("#load-error").textContent = `Unable to load the IT workspace. ${error.message}`; $("#load-error").hidden = false;
      if (!state.data || [401, 403].includes(error.status)) {
        state.data = null; state.rows = []; $("#it-content").hidden = true;
        $("#it-metrics").replaceChildren(node("div", "loading-card", "The IT workspace is unavailable. Use Refresh workspace to try again."));
        if ($("#application-dialog").open) $("#application-dialog").close();
      }
    } finally { state.loading = false; $("#refresh").disabled = false; $("#it-content").setAttribute("aria-busy", "false"); if(state.queued){state.queued=false;load();} }
  }

  function structuredItems(title, values, format) {
    if (!values.length) return null;
    const details = append(node("details"), node("summary", "", `${title} (${number(values.length)})`));
    const ul = node("ul", "it-evidence-list");
    values.forEach(value => ul.append(append(node("li"), format(value))));
    return append(details, ul);
  }
  function recordLabel(value, type, tenant) {
    const record = list(type === "package" ? state.connections?.packages : state.connections?.groups).find(item => item.id === value.id) || value;
    const name = record.name || record.display_name || value.name || value.display_name || value.id || "Unnamed";
    const label = append(node("div", "it-connected-record"), newTabLink(name, portal(type, value.id, tenant), "it-object-name"));
    if (value.id && ["group", "package"].includes(type)) append(label, objectLink(type, value.id, tenant, `${number(record.user_count)} users ↗`, "it-count-link"));
    if (value.id) append(label, node("div", "it-evidence-id", value.id));
    return label;
  }

  function renderConnections(row) {
    const s = source(row), data = state.connections, section = node("section", "it-connections");
    const heading = append(node("div", "it-connection-heading"), append(node("div"), node("p", "eyebrow", "CONNECTED ENTRA EVIDENCE"), node("h3", "", "People, access & dependencies")), newTabLink("Open application in Entra ↗", portal("application", s.service_principal_id, s.tenant_id), "button button-quiet"));
    append(section, heading);
    if (!data) {
      append(section, node("p", state.connectionsError ? "it-connection-error" : "small-label", state.connectionsError || "Connecting this application to collected groups, people, and access packages…"));
      return section;
    }
    const groups = list(data.groups), packages = list(data.packages), users = list(data.users), activity = data.activity || {};
    const tenant = data.tenant_id || s.tenant_id, id = s.service_principal_id;
    const count = (key, fallback) => Object.hasOwn(data.counts || {}, key) ? data.counts[key] : fallback;
    const userCount = count("effective_users", data.users ? users.length : null), groupCount = count("groups", data.groups ? groups.length : null), packageCount = count("packages", data.packages ? packages.length : null);
    const metrics = node("div", "it-connected-metrics");
    [
      ["Effective assigned people", userCount, "application", userCount === null ? `${number(users.length)} observed; full count unavailable` : "Distinct collected user IDs"],
      ["Assigned groups", groupCount, "application", "Follow a group to its members"],
      ["Connected access packages", packageCount, "application", "Matched through resource IDs"],
      ["Recorded sign-ins · 30 days", activity.sign_in_count ?? data.sign_in_count, "application", "Collected activity window"],
    ].forEach(([label, count, type, note]) => {
      append(metrics, append(node("div", "it-connected-metric"), node("span", "small-label", label), objectLink(type, id, tenant, number(count), "it-connected-count"), node("span", "small-label", note)));
    });
    append(section, metrics);
    const diagram = node("div", "it-relationship-map"); diagram.setAttribute("aria-label", "Application relationships to groups, people, and access packages");
    const appNode = append(node("div", "it-map-node it-map-app"), node("span", "eyebrow", "APPLICATION"), newTabLink(appName(row), portal("application", id, tenant), "it-map-title"), sourceLink("enterprise", id, "Enterprise application evidence ↗"));
    const groupsNode = append(node("div", "it-map-node"), node("span", "eyebrow", "ASSIGNED GROUPS"), node("strong", "it-map-total", `${number(groupCount)} ${groupCount === 1 ? "group" : "groups"}`));
    const groupList = node("ul", "it-map-object-list");
    groups.slice(0, 5).forEach(group => groupList.append(append(node("li"), recordLabel(group, "group", tenant))));
    append(groupsNode, groupList, groups.length > 5 ? node("p", "small-label", `+ ${number(groups.length - 5)} more in Assigned groups below`) : null, sourceLink("assignments", id, "Assignment evidence ↗"));
    const peopleNode = append(node("div", "it-map-node it-map-people"), node("span", "eyebrow", "PEOPLE"), objectLink("application", id, tenant, userCount === null ? `${number(users.length)} observed people ↗` : `${number(userCount)} assigned people ↗`, "it-map-title"), node("p", "small-label", "Direct assignments + group members, deduplicated by user ID"), objectLink("application", id, tenant, "Search people & export CSV ↗", "it-source-link"));
    const packageNode = append(node("div", "it-map-node it-map-packages"), node("span", "eyebrow", "ACCESS PACKAGES"), node("strong", "it-map-total", `${number(packageCount)} connected ${packageCount === 1 ? "package" : "packages"}`));
    const packageList = node("ul", "it-map-object-list");
    packages.slice(0, 5).forEach(pkg => packageList.append(append(node("li"), recordLabel(pkg, "package", tenant))));
    append(packageNode, packageList, packages.length > 5 ? node("p", "small-label", `+ ${number(packages.length - 5)} more in Access governance below`) : null, node("p", "small-label", "Counts reflect users in package resources"), sourceLink("packages", id, "Package resource evidence ↗"));
    append(diagram, appNode, groupsNode, peopleNode, packageNode); append(section, diagram);
    const observed = data.source_completed_at || data.collected_at;
    const sourceDates = list(data.sources).map(item => `${item.label || item.source_id || item.id}: ${formatDate(item.source_completed_at || item.collected_at)}`);
    append(section, node("p", "it-collection-caption", sourceDates.length ? `Collection dates · ${sourceDates.join(" · ")}` : observed ? `Collected ${formatDate(observed)} · Counts come from accepted source evidence.` : "Counts come from accepted source evidence. Collection dates are available with each source."));
    list(data.warnings).forEach(warning => append(section, node("p", "it-connection-warning", warning)));
    const recent = list(activity.people);
    const activityPanel = append(node("div", "it-activity-panel"), append(node("div", "it-connection-heading"), append(node("div"), node("h3", "", activity.ranking_available ? "Most active users" : "Recent user activity"), node("p", "section-hint", activity.frequency_ranking_reason || "People recorded as the application's latest user each day. Recorded days are observations, not per-user sign-in totals.")), objectLink("application", id, tenant, "Explore all people ↗", "text-button")));
    if (recent.length) {
      const table = node("table", "it-activity-table"), head = append(node("thead"), append(node("tr"), ...["Person", activity.ranking_available ? "Successful sign-ins" : "Recorded days", "Last recorded activity"].map(text => node("th", "", text))));
      const body = node("tbody");
      recent.slice(0, 8).forEach(person => append(body, append(node("tr"), cell(append(node("div"), newTabLink(person.display_name || person.upn || person.id, portal("user", person.id || person.user_id, tenant), "it-person-name"), node("div", "cell-secondary", person.department || person.upn || ""))), cell(number(activity.ranking_available ? person.successful_sign_in_count : person.recorded_days), "cell-number"), cell(formatDate(person.last_sign_in_at)))));
      append(table, head, body); append(activityPanel, append(node("div", "table-scroll"), table));
    } else append(activityPanel, node("p", "it-activity-empty", "No identifiable users appear in the recorded activity for this application. Assigned people are available through the counts above."));
    if(activity.people_has_more&&activity.people_url)activityPanel.append(newTabLink(`View all ${activity.people_total} people with activity ↗`,activity.people_url,"text-button"));
    append(activityPanel, sourceLink("access", s.app_id || id, "Inspect daily sign-in evidence ↗", "DailyActivity")); append(section, activityPanel);
    return section;
  }

  function renderEvidence(row) {
    const s = source(row), column = node("div", "it-evidence-column");
    append(column, evidenceSection("Identity & authentication", [["Service principal ID", s.service_principal_id], ["Application ID", s.app_id], ["Tenant ID", s.tenant_id], ["Object type", s.service_principal_type], ["Publisher", s.publisher], ["Enabled", bool(s.enabled)], ["SSO mode", s.sso_mode], ["Assignment required", bool(s.assignment_required)], ["Created", formatDate(s.created_at)], ["Last changed", formatDate(s.last_changed_at)]]));
    append(column, evidenceSection("Ownership", [["Entra owner count", number(s.owner_count)], ["Recorded Entra owners", list(s.owner_display_names).join("; ")], ["Owner evidence source", s.owner_source]]));
    const access = evidenceSection("Access & activity", [["Direct user assignments", number(s.direct_user_assignments)], ["Group assignments", number(s.group_assignments)], ["Effective user assignments", number(s.effective_user_assignments)], ["Sign-in events · 30 days", number(s.sign_in_events_30d)], ["Access collection status", s.access_collection_status], ["Last accessed (source)", formatDate(s.last_accessed_at)]]);
    append(access, node("p", "small-label it-snapshot-hint", "Workbook values below are preserved for comparison with the connected JSON counts above."), structuredItems("Assigned groups", state.connections?.groups ? list(state.connections.groups) : list(s.assigned_groups), group => recordLabel(group, "group", s.tenant_id)));
    append(column, access);
    const provisioning = evidenceSection("Provisioning", [["Enabled", bool(s.provisioning_enabled)], ["Collection status", s.provisioning_status], ["Job count", number(s.provisioning_job_count)]]);
    append(provisioning, structuredItems("Provisioning jobs", state.connections?.provisioning?.jobs ? list(state.connections.provisioning.jobs) : list(s.provisioning_jobs), job => append(node("div"), newTabLink(job.name || job.template_id || job.id, portal("provisioning", s.service_principal_id, s.tenant_id), "it-object-name"), job.scope_user_count !== null && job.scope_user_count !== undefined ? objectLink("application", s.service_principal_id, s.tenant_id, `${number(job.scope_user_count)} assigned scope users ↗`, "it-count-link") : null, node("div", "", [job.status, job.schedule_state, job.schema_read_failed ? "Schema read failed" : null].filter(present).join(" · ") || "Status not recorded"), node("div", "it-evidence-id", job.id))));
    if (state.connections?.provisioning?.count_basis) append(provisioning, node("p", "small-label it-snapshot-hint", state.connections.provisioning.count_basis));
    const scopeGroups = list(s.source_provenance?.provisioning_scope_groups);
    if (scopeGroups.length) append(provisioning, structuredItems("Potential provisioning scope groups", scopeGroups, group => recordLabel(group, "group", s.tenant_id)), node("p", "small-label it-snapshot-hint", s.source_provenance?.provisioning_scope_basis || "Assigned groups are potential provisioning scope, not proof that every member is provisioned."));
    append(column, provisioning, evidenceSection("Certificates", [["Certificate count", number(s.certificate_count)], ["Earliest expiry", formatDate(s.certificate_earliest_expiry)], ["Source certificate status", s.certificate_status]]));
    const governance = evidenceSection("Access governance", [["Collection status", s.governance_status], ["Collected", formatDate(s.governance_completed_at)], ["Governed resources", number(s.governed_resource_count)], ["Governed member rows", number(s.governed_member_rows)], ["Ungoverned member rows", number(s.ungoverned_member_rows)], ["Access package count", number(s.access_package_count)], ["CSA-covered users", number(s.csa_covered_user_count)], ["CSA coverage", numeric(s.csa_coverage_percent) === null ? "—" : `${number(s.csa_coverage_percent)}%`]]);
    if (state.connections?.packages) append(governance, structuredItems("Access packages", list(state.connections.packages), pkg => recordLabel(pkg, "package", s.tenant_id)));
    else append(governance, structuredItems("Access package names", list(s.access_package_names), name => node("span", "", name)), structuredItems("Access packages", list(s.access_packages), pkg => recordLabel(pkg, "package", s.tenant_id)));
    append(column, governance);
    const candidates = s.source_provenance?.svr_candidates;
    if (candidates && typeof candidates === "object") {
      const requestLinks = node("div", "it-request-links"); list(candidates.request_keys).forEach(key => append(requestLinks, newTabLink(key, window.EntraLinks?.jira(key), "")));
      const requests = evidenceSection("Software vendor request candidates", [["Name-based candidates found", bool(candidates.found)], ["Candidate request keys", requestLinks]]);
      append(requests, node("p", "small-label it-snapshot-hint", candidates.interpretation || "Workbook name-based review candidates only; not a verified application link or an approval decision."));
      append(column, requests);
    }
    const provenance = evidenceSection("Record provenance", [["Source completed", formatDate(s.source_completed_at)], ["Present in latest source", row.source_present_in_latest === false ? "No — retained for review history" : "Yes"], ["Managed record version", row.version]]);
    if (s.source_provenance && typeof s.source_provenance === "object") {
      const details = append(node("details"), node("summary", "", "Source provenance"));
      append(details, detailsList(Object.entries(s.source_provenance).filter(([key]) => !["provisioning_scope_groups", "provisioning_scope_basis", "svr_candidates"].includes(key)).map(([key, value]) => [key.replace(/_/g, " "), valueText(value)])));
      append(provenance, details);
    }
    if (list(s.warnings).length) append(provenance, append(node("ul", "it-warning-list"), ...s.warnings.map(warning => node("li", "", warning))));
    append(column, provenance);
    return column;
  }

  function formField(label, name, value, options = {}) {
    const field = node("label", `form-field${options.full ? " full" : ""}`); append(field, node("span", "", label));
    const input = options.options ? node("select") : node(options.multiline ? "textarea" : "input");
    input.name = name;
    input.setAttribute("aria-label", label);
    if (options.options) options.options.forEach(option => input.append(new Option(option, option)));
    else if (!options.multiline) input.type = options.type || "text";
    input.value = value ?? "";
    if (options.required) input.required = true;
    if (options.max) input.maxLength = options.max;
    if (options.multiline) input.rows = options.rows || 3;
    return append(field, input);
  }

  function renderReview(row, audit, ready) {
    const m = management(row), column = node("div", "it-review-panel");
    append(column, node("h3", "", "Technical review"), node("p", "section-hint", "Record the technical owner and review decision. These are management records in this app; source evidence is preserved separately."));
    if (!canEdit()) append(column, node("div", "readonly-note", "Technical review is read-only for this session."));
    const form = node("form"); form.setAttribute("aria-label", "Technical application review");
    const fields = node("fieldset", "form-section"); fields.disabled = !canEdit() || !ready;
    const grid = node("div", "field-grid");
    const transitions = { Unreviewed: ["Unreviewed", "In progress"], "In progress": ["In progress", "Reviewed", "Exception"], Reviewed: ["Reviewed", "In progress"], Exception: ["Exception", "In progress", "Reviewed"] };
    append(grid, formField("Technical owner", "technical_owner", m.technical_owner, { full: true, max: 500 }), formField("Review status", "review_status", m.review_status, { options: transitions[m.review_status] || [m.review_status] }), formField("Criticality", "criticality", m.criticality, { options: ["Unknown", "Low", "Medium", "High", "Critical"] }), formField("Next review date", "next_review_date", fieldDate(m.next_review_date), { type: "date", full: true }), formField("Technical review notes", "notes", m.notes, { multiline: true, full: true, max: 10000 }));
    append(fields, grid);
    if (canEdit()) {
      append(fields, node("p", "required-note it-snapshot-hint", "Start an unreviewed application with In progress. Reviewed and Exception decisions require a technical owner; an Exception also requires a future review date. Every change requires a reason and evidence reference."));
      append(fields, append(node("div", "field-grid"), formField("Reason for this change *", "reason", "", { multiline: true, full: true, required: true, max: 2000 }), formField("Evidence reference *", "evidence", "", { full: true, required: true, max: 2000 })));
    }
    const error = node("div", "form-error"); error.hidden = true; error.setAttribute("role", "alert");
    append(form, fields, error);
    if (canEdit()) { const save = node("button", "button button-primary", "Save technical review"); save.type = "submit"; save.disabled = !ready; append(form, append(node("div", "form-actions"), node("span", "small-label", `Record version ${row.version}`), save)); }
    form.addEventListener("submit", async event => {
      event.preventDefault(); if (!canEdit() || !ready || state.saving) return;
      const formData = new FormData(form), next = {};
      ["technical_owner", "review_status", "criticality", "next_review_date", "notes"].forEach(key => { next[key] = String(formData.get(key) || "").trim(); });
      const reason = String(formData.get("reason") || "").trim(), evidence = String(formData.get("evidence") || "").trim();
      if (!reason || !evidence) { error.textContent = "Enter a reason and an evidence reference before saving."; error.hidden = false; return; }
      state.saving = true; fields.disabled = true; $("button[type=submit]", form).disabled = true; error.hidden = true;
      try {
        await api(`/api/it/applications/${encodeURIComponent(row.id)}`, { method: "PATCH", body: JSON.stringify({ version: row.version, management: next, reason, evidence }) });
        $("#application-dialog").close(); toast("Technical review saved with its evidence and audit history."); await load();
      } catch (saveError) { error.textContent = saveError.message; error.hidden = false; }
      finally { state.saving = false; fields.disabled = !canEdit(); const save = $("button[type=submit]", form); if (save) save.disabled = !canEdit(); }
    });
    append(column, form);
    const links = list(row.linked_assets), linked = append(node("section", "it-evidence-section audit-section"), node("h3", "", "Business portfolio links"), node("p", "section-hint", "Links use the tenant and service principal IDs in portfolio mapping evidence. Candidate mappings still require review."));
    if (!links.length) append(linked, node("p", "small-label", "No matching portfolio mapping was found for this Entra service principal."));
    else {
      const ul = node("ul", "it-link-list");
      links.forEach(asset => { const link = node("a", "", asset.name || asset.id); link.href = `/?asset=${encodeURIComponent(asset.id)}`; append(ul, append(node("li"), link, badge(asset.mapping_status || "Candidate", asset.mapping_status === "Accepted" ? "green" : "amber"))); });
      append(linked, ul);
    }
    append(column, linked);
    const history = append(node("section", "audit-section"), node("h3", "", "Audit trail"));
    if (!ready) append(history, node("p", "audit-empty", "Loading review history…"));
    else if (!audit.length) append(history, node("p", "audit-empty", "No technical review changes have been recorded."));
    else audit.forEach(entry => {
      const details = append(node("details", "audit-entry"), node("summary", "", `${formatDate(entry.at)} · ${entry.actor || "Unknown actor"} · ${entry.action || "Review updated"}`));
      append(details, node("pre", "it-audit-details", JSON.stringify({ before: entry.before, after: entry.after }, null, 2)));
      append(history, details);
    });
    append(column, history);
    return column;
  }

  function securityEvidence(row) {
    const section=node('section','it-evidence-section'),status=node('p','small-label','Loading Defender evidence…');
    section.append(node('h3','','Shadow AI security'),status);
    const principal=String(source(row).service_principal_id||'').toLowerCase();
    section.append(newTabLink('Open Shadow AI report ↗','/shadow-ai?'+new URLSearchParams({tab:'apps',entra:principal,workspace:window.samTenant||'DSUS'}),'text-button'));
    // A failed optional security read does not hide accepted Entra evidence.
    api('/api/shadow-ai',{signal:AbortSignal.timeout(45000)}).then(data=>{
      const apps=list(data.apps).filter(a=>list(a.entra_applications).some(e=>String(e.id).toLowerCase()===principal));
      status.textContent=`${data.status} · Collected ${formatDate(data.observed_at)} · ${apps.length} related AI applications`;
      if(data.status==='Not collected'){status.textContent='Defender evidence has not been collected.';return;}
      if(!apps.length){section.append(node('p','small-label','No catalog-domain or application-ID connection is present in the collected security evidence.'));return;}
      for(const a of apps){const people=list(data.observations).filter(p=>p.app_id===a.id),devices=new Set(people.flatMap(p=>list(p.endpoint).map(e=>e.DeviceId))),exposed=new Set(people.flatMap(p=>list(p.endpoint).filter(e=>e.ExposureLevel==='High').map(e=>e.DeviceId)));
        section.append(evidenceSection(a.name,[['Entra connection',a.entra_match],['Defender score (10 safest)',a.risk_score],['Sanction tags',list(a.tags).join(', ')||'Unknown'],['Observed directory users',a.users],['Observed endpoint devices',devices.size],['High-exposure devices',exposed.size]]));
      }
      section.append(node('p','small-label','Domain connections are candidates. Source security evidence does not change reviewed application decisions.'));
    }).catch(error=>{status.textContent=`Security evidence unavailable. ${error.message}`;});
    return section;
  }
  function renderDetail(row, audit = [], ready = true) {
    $("#dialog-title").textContent = appName(row);
    const content = $("#dialog-content"), intro = node("div", "it-detail-intro");
    append(intro, badge(source(row).enabled === true ? "Enabled in Entra" : source(row).enabled === false ? "Disabled in Entra" : "Enabled state unknown", source(row).enabled === true ? "green" : ""), badge(management(row).review_status, management(row).review_status === "Reviewed" ? "green" : ""));
    attention(row).filter(signal => signal.key !== "access-unknown" || state.connections?.activity?.collection_status !== "Complete").forEach(signal => intro.append(badge(signal.label, signal.tone)));
      content.replaceChildren(intro, renderConnections(row), ...(ready?[securityEvidence(row)]:[]), append(node("div", "it-detail-layout"), renderEvidence(row), renderReview(row, audit, ready)));
    content.setAttribute("aria-busy", String(!ready));
  }
  async function openApplication(id) {
    const initial = state.rows.find(row => row.id === id)||{id,source:{display_name:"Loading application…"},management:{},linked_assets:[]};
    state.detailId = id; state.connections = null; state.connectionsError = null; const token = ++state.detailToken;
    renderDetail(initial, [], false);
    const dialog = $("#application-dialog"); if (!dialog.open) dialog.showModal(); dialog.scrollTop = 0;
    try {
      const [detailResult, connectionsResult] = await Promise.allSettled([api(`/api/it/applications/${encodeURIComponent(id)}`), api(`/api/it/applications/${encodeURIComponent(id)}/connections`)]);
      if (state.detailId !== id || token !== state.detailToken || !dialog.open) return;
      if (connectionsResult.status === "fulfilled") state.connections = connectionsResult.value;
      else state.connectionsError = `Connected evidence is unavailable. ${connectionsResult.reason.message}`;
      if (detailResult.status !== "fulfilled") throw detailResult.reason;
      const detail = detailResult.value;
      renderDetail(detail.application || initial, list(detail.audit));
    } catch (error) {
      if (token !== state.detailToken || !dialog.open) return;
      const warning = node("div", "notice error-notice it-detail-error", `Unable to load the current review record. ${error.message}`); warning.setAttribute("role", "alert");
      $("#dialog-content").prepend(warning); $("#dialog-content").setAttribute("aria-busy", "false");
    }
  }

  $("#refresh").addEventListener("click", () => load(true));
  $("#filters").addEventListener("submit", event => event.preventDefault());
  let searchTimer;
  $("#search").addEventListener("input", () => { state.page = 1; clearTimeout(searchTimer);searchTimer=setTimeout(reloadPage,250); });
  ["enabled", "sso", "review", "attention"].forEach(id => $(`#${id}-filter`).addEventListener("change", () => { state.page = 1; reloadPage(); }));
  $("#hide-microsoft").addEventListener("change", () => { if($("#hide-microsoft").checked)window.SamTable?.clearPublisherFilter("entra"); state.page = 1; reloadPage(); });
  $("#reset-filters").addEventListener("click", () => { $("#filters").reset(); window.SamTable?.clearPublisherFilter("entra"); state.page = 1; reloadPage(); });
  document.querySelectorAll("[data-sort]").forEach(button => button.addEventListener("click", () => { const sort = button.dataset.sort; state.direction = state.sort === sort ? -state.direction : 1; state.sort = sort; state.page = 1; reloadPage(); }));
  $("#previous-page").addEventListener("click", () => { state.page--; reloadPage(); });
  $("#next-page").addEventListener("click", () => { state.page++; reloadPage(); });
  $("#close-dialog").addEventListener("click", () => $("#application-dialog").close());
  $("#application-dialog").addEventListener("close", () => { state.detailId = null; state.detailToken++; });
  load();
})();
