"use strict";

(() => {
  const $ = (selector, root = document) => root.querySelector(selector);
  const state = {
    data: null, view: "portfolio", search: "", businessUnit: new URLSearchParams(location.search).get("business_unit")||"", lifecycle: "",
    relationship: "", sort: "name", direction: 1, reviewStatus: "open", page: 1, loading: false, queued:false, assetId: null, sourceOffset:0, detailCache:new Map(),
  };
  const requestedView = new URLSearchParams(location.search).get("view");
  if (["portfolio","approvals","reviews","renewals","quality"].includes(requestedView)) state.view=requestedView;
  const pageSize = 50;
  const lifecycles = ["Unknown", "Proposed", "Active", "Retiring", "Retired"];
  const lifecycleTransitions = {
    Unknown: ["Proposed", "Active"], Proposed: ["Active", "Retired"],
    Active: ["Retiring"], Retiring: ["Active", "Retired"], Retired: ["Proposed"],
  };
  const reviewStatuses = ["Detected", "Triaged", "Evidence supplied", "SME reviewed", "Accepted", "Corrected", "Rejected", "Exception", "Revalidated", "Closed"];
  const reviewTransitions = {
    Detected: ["Triaged"], Triaged: ["Evidence supplied"], "Evidence supplied": ["SME reviewed"],
    "SME reviewed": ["Accepted", "Corrected", "Rejected", "Exception"],
    Accepted: ["Revalidated"], Corrected: ["Revalidated"], Rejected: ["Revalidated"],
    Exception: ["Revalidated"], Revalidated: ["Closed"], Closed: ["Triaged"],
  };
  const viewCopy = {
    approvals: ["PORTFOLIO APPROVALS", "Review and align your catalog.", "Approve proposed SVR links or choose the right asset and Entra application."],
    portfolio: ["PORTFOLIO WORKSPACE", "A clearer view of your software.", "Connect ownership, lifecycle decisions, and the evidence behind them."],
    reviews: ["REVIEW WORKSPACE", "Turn findings into decisions.", "Assign an owner, capture evidence, and move each review toward closure."],
    renewals: ["LIFECYCLE PLANNING", "Make the next renewal intentional.", "Review renewal and notice dates alongside ownership and lifecycle decisions."],
    quality: ["DATA QUALITY", "Know what your evidence supports.", "Inspect source coverage and unresolved gaps before making portfolio decisions."],
  };
  const icons = {
    portfolio: "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z",
    owner: "M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8M22 21v-2a4 4 0 0 0-3-3.9M16 3.1a4 4 0 0 1 0 7.8",
    review: "M9 5H5v16h14V5h-4M9 3h6v4H9zM8 13l2 2 5-5",
    calendar: "M3 5h18v16H3zM16 3v4M8 3v4M3 11h18M8 15h3M8 18h6",
  };

  function node(tag, className, text) {
    const element = document.createElement(tag);
    if (className) element.className = className;
    if (text !== undefined && text !== null) element.textContent = String(text);
    return element;
  }
  function append(parent, ...children) {
    children.filter(Boolean).forEach(child => parent.append(child));
    return parent;
  }
  function icon(name) {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("d", icons[name] || icons.portfolio);
    svg.append(path);
    return svg;
  }
  const present = value => value !== null && value !== undefined && String(value).trim() !== "" && String(value).trim().toLowerCase() !== "null";
  const display = value => present(value) ? String(value) : "Unknown";
  const number = value => present(value) && Number.isFinite(Number(value)) ? Number(value).toLocaleString() : "Unknown";
  const source = asset => asset.source || {};
  const management = asset => asset.management || {};
  const assetName = asset => display(effective(asset,"name"));
  const lifecycle = asset => management(asset).lifecycle || "Unknown";
  const effective = (asset, key) => ["business_owner","technical_owner"].includes(key)&&Array.isArray(management(asset)[`${key}_ids`])?management(asset)[key]:key==="business_unit"&&Object.hasOwn(management(asset),key)?management(asset)[key]:["business_owner","technical_owner"].includes(key)&&management(asset)[`${key}_id`]==="" ? "" : present(management(asset)[key]) ? management(asset)[key] : source(asset)[key];
  const isOpen = finding => finding.status !== "Closed";
  const readonly = (permission="portfolio.write") => state.data?.read_only === true || !state.data?.permissions?.includes(permission);
  const assetById = id => state.data.assets.find(asset => String(asset.id) === String(id)) || state.detailCache.get(String(id))?.asset;
  const list = value => Array.isArray(value) ? value : [];
  const catalogName = value => String(value || "").toLocaleLowerCase().normalize("NFKD").replace(/[\u0300-\u036f]/g, "").replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
  function portfolioSlug(asset) {
    const base = catalogName(assetName(asset)) || "portfolio-entry";
    const peers = list(state.data?.assets).filter(item => catalogName(assetName(item)) === base);
    return peers.length > 1 ? `${base}--${String(asset.id).slice(0, 8)}` : base;
  }
  const portfolioPath = asset => asset.path || `/portfolio/${encodeURIComponent(portfolioSlug(asset))}`;
  function openPortfolioAsset(asset, replace = false) {
    if (!asset) return;
    const path = portfolioPath(asset);
    if (window.history?.[replace ? "replaceState" : "pushState"]) window.history[replace ? "replaceState" : "pushState"]({}, "", path);
    openAsset(asset.id);
  }
  function routePortfolioAsset() {
    const match = (location.pathname||"").match(/^\/portfolio\/([^/]+)\/?$/);
    if (!match) return null;
    const slug = decodeURIComponent(match[1]);
    return list(state.data?.assets).find(asset => portfolioSlug(asset) === slug) || null;
  }
  const today = () => {
    const current = new Date();
    return new Date(current.getFullYear(), current.getMonth(), current.getDate());
  };
  function parseDate(value) {
    if (!present(value)) return null;
    const raw = String(value);
    const date = /^\d{4}-\d{2}-\d{2}$/.test(raw) ? new Date(`${raw}T00:00:00`) : new Date(raw);
    return Number.isNaN(date.getTime()) ? null : date;
  }
  function formatDate(value, withTime = false) {
    const date = parseDate(value);
    if (!date) return "Unknown";
    return new Intl.DateTimeFormat(undefined, withTime
      ? { month: "short", day: "numeric", year: "numeric", hour: "numeric", minute: "2-digit" }
      : { month: "short", day: "numeric", year: "numeric" }).format(date);
  }
  function daysUntil(value) {
    const date = parseDate(value);
    return date ? Math.ceil((date.getTime() - today().getTime()) / 86400000) : null;
  }
  function upcoming(asset) {
    const days = daysUntil(effective(asset, "renewal_date"));
    return days !== null && days >= 0 && days <= 90 && lifecycle(asset) !== "Retired";
  }
  function money(asset) {
    const src = source(asset);
    if (!present(src.annual_cost)) return "Unknown";
    const raw = String(src.annual_cost);
    const decimal = raw.match(/^(-?)(\d+)(\.\d+)?$/);
    // Keep the exact source decimal; converting monetary strings to Number can lose precision.
    const amount = decimal ? `${decimal[1]}${decimal[2].replace(/\B(?=(\d{3})+(?!\d))/g, ",")}${decimal[3] || ""}` : raw;
    return present(src.currency) ? `${src.currency} ${amount}` : `${amount} · currency unknown`;
  }
  function completeness(asset) {
    const value = source(asset).completeness;
    return present(value) && Number.isFinite(Number(value)) ? `${Number(value).toLocaleString()}%` : "Unknown";
  }
  function pill(value, tone) {
    const label = display(value);
    const inferredTone = tone || ({ Active: "green", Accepted: "green", Revalidated: "green", Closed: "green", Retiring: "amber", Proposed: "blue", Triaged: "blue", "Evidence supplied": "blue", "SME reviewed": "blue", Exception: "amber", Critical: "red", High: "red", Medium: "amber", Low: "blue", Rejected: "red" }[label] || "");
    return append(node("span", `pill ${inferredTone}`), node("span", "status-dot"), document.createTextNode(label));
  }
  function button(text, className, action) {
    const control = node("button", className, text);
    control.type = "button";
    if (action) control.addEventListener("click", action);
    return control;
  }
  function cell(primary, secondary, className) {
    const td = node("td", className);
    td.append(primary instanceof Node ? primary : node("div", "", display(primary)));
    if (present(secondary)) td.append(node("div", "cell-secondary", secondary));
    return td;
  }
  function card(title, description, accessory) {
    const container = node("section", "card");
    const heading = append(node("div", "card-heading"), append(node("div"), node("h2", "", title), description ? node("p", "card-description", description) : null), accessory);
    container.append(heading);
    return container;
  }
  function showToast(message) {
    const toast = $("#toast");
    toast.textContent = message;
    toast.hidden = false;
    clearTimeout(showToast.timer);
    showToast.timer = setTimeout(() => { toast.hidden = true; }, 4500);
  }
  const requestTrace=[];
  async function api(path, options = {}) {
    const started=Date.now();
    const response = await fetch(path, { credentials: "same-origin", cache:"no-store", ...options, headers: { Accept: "application/json", ...(options.body ? { "Content-Type": "application/json", "X-Requested-With": "software-asset-manager" } : {}), ...options.headers } });
    requestTrace.unshift({path,method:options.method||"GET",status:response.status||200,duration_ms:Date.now()-started,at:new Date().toISOString()});requestTrace.splice(100);
    if (!response.ok) {
      let message = `Request failed (${response.status}).`;
      try {
        const body = await response.json();
        message = typeof body.error === "string" ? body.error : (body.message || message);
      } catch (_) { /* Keep the status if the upstream did not return JSON. */ }
      if (response.status === 401) message = "Your session has expired. Sign in again, then refresh the page.";
      if (response.status === 409) message = "This record changed since you opened it. Close this dialog and refresh before saving again.";
      throw new Error(message);
    }
    return response.status === 204 ? null : response.json();
  }
  function pageQuery(){
    const table=window.SamTable?.query(state.view)||{},params=new URLSearchParams(location.search);
    const sort=table.sort||(state.sort==='name'&&state.view==='reviews'?'title':state.sort==='name'&&state.view==='renewals'?'renewal':state.sort);
    return new URLSearchParams({view:state.view,search:state.search.trim(),business_unit:state.businessUnit,lifecycle:state.lifecycle,relationship:state.relationship,
      owner:params.get('owner')||'',tenant:params.get('tenant')||'',review_status:state.reviewStatus,filters:JSON.stringify(table.filters||[]),sort,
      direction:table.sort?table.direction:state.direction===1?'asc':'desc',offset:(state.page-1)*pageSize,limit:pageSize,source_offset:state.sourceOffset});
  }
  function reloadPage(){if(state.data?.paged)load();else render();}
  const stats=(key,fallback)=>state.data?.paged?Number(state.data.stats?.[key]||0):fallback;
  const rowTotal=rows=>state.data?.paged?Number(state.data.total):rows.length;
  async function load(announce = false) {
    if (state.loading) {state.queued=true;return false;}
    const query=pageQuery().toString();
    state.loading = true;
    $("#refresh").disabled = true;
    $("#content").setAttribute("aria-busy", "true");
    $("#load-error").hidden = true;
    try {
      const data = await api("/api/bootstrap?"+query);
      if(query!==pageQuery().toString()){state.queued=true;return false;}
      if(data.paged && state.page>1 && !data.total || data.paged && state.page>Math.max(1,Math.ceil(data.total/pageSize))){state.page=Math.max(1,Math.ceil(data.total/pageSize));state.queued=true;return false;}
      state.data = { ...data, assets: list(data.assets), findings: list(data.findings), sources: list(data.sources) };
      const inspectorButton=$("#api-contracts");
      if(inspectorButton){inspectorButton.hidden=!isAdmin()||!state.data.permissions.includes("contracts.read");inspectorButton.onclick=()=>openContractInspector(document.body);}
      populateFilters();
      render();
      if (announce) showToast("Portfolio refreshed from saved decisions and the latest accepted source evidence.");
      return true;
    } catch (error) {
      const warning = $("#load-error");
      warning.textContent = `Unable to load the workspace. ${error.message}`;
      warning.hidden = false;
      if (!state.data) {
        $("#metrics").replaceChildren();
        $("#content").replaceChildren(emptyState("Workspace unavailable", "Check that the service is running and that you have access, then use Refresh to try again."));
        $("#source-summary").textContent = "Source snapshots unavailable";
      }
      return false;
    } finally {
      state.loading = false;
      $("#refresh").disabled = false;
      $("#content").setAttribute("aria-busy", "false");
      if(state.queued){state.queued=false;load();}
    }
  }
  function populateFilters() {
    const select = $("#business-unit");
    const units = state.data.paged?list(state.data.business_units):[...new Set(state.data.assets.map(asset => display(effective(asset,"business_unit"))))].sort((a, b) => a.localeCompare(b));
    select.replaceChildren(new Option("All business units", ""));
    units.forEach(unit => select.add(new Option(unit, unit)));
    if (state.businessUnit && !units.includes(state.businessUnit)) state.businessUnit = "";
    select.value = state.businessUnit;
  }
  function filteredAssets() {
    if(state.data.paged)return state.data.assets;
    const query = state.search.trim().toLocaleLowerCase();
    return state.data.assets.filter(asset => {
      const src = source(asset);
      const searchable = [assetName(asset), effective(asset,"business_unit"), effective(asset, "business_owner"), effective(asset, "technical_owner"), management(asset).purpose].filter(present).join(" ").toLocaleLowerCase();
      const missingOwner=!["Connected","Resolved legacy email"].includes(asset.owners?.business_owner?.status);
      const connected=management(asset).mapping_status==="Accepted" && list(asset.technical_evidence?.applications).some(a=>a.enterprise);
      if(state.relationship==="owner"&&!missingOwner || state.relationship==="unmapped"&&connected || state.relationship==="connected"&&!connected) return false;
      const owner = new URLSearchParams(location.search).get("owner");
      const tenant = new URLSearchParams(location.search).get("tenant");
      return (!owner || (tenant===src.tenant && Object.values(asset.owners||{}).some(o=>o.id===owner||list(o.owners).some(p=>p.kind==="user"&&p.id===owner)))) && (!query || searchable.includes(query)) && (!state.businessUnit || display(effective(asset,"business_unit")) === state.businessUnit) && (!state.lifecycle || lifecycle(asset) === state.lifecycle);
    });
  }
  function filteredFindings(assets) {
    if(state.data.paged)return state.data.findings;
    const ids = new Set(assets.map(asset => String(asset.id)));
    return state.data.findings.filter(finding => ids.has(String(finding.asset_id)));
  }
  function metric(label, value, note, iconName, tone, ratio) {
    const container = node("article", `metric ${tone || ""}`);
    append(container, append(node("div", "metric-label"), node("span", "", label), append(node("span", "metric-mark"), icon(iconName))), node("div", "metric-value", value), node("p", "metric-note", note));
    if (ratio !== undefined) {
      const bar = node("span");
      bar.style.width = `${Math.max(0, Math.min(100, ratio * 100))}%`;
      container.append(append(node("div", "metric-line"), bar));
    }
    return container;
  }
  function renderMetrics(assets) {
    const count = stats("count",assets.length);
    const attested = stats("attested",assets.filter(asset => management(asset).owner_attestation === "Accepted").length);
    const findings = filteredFindings(assets);
    const open = stats("open",findings.filter(isOpen).length);
    const renewals = stats("renewals",assets.filter(upcoming).length);
    const missingDates = stats("missing_dates",assets.filter(asset => !parseDate(effective(asset, "renewal_date"))).length);
    $("#metrics").replaceChildren(
      metric("Software assets", count.toLocaleString(), `${stats("active",assets.filter(asset => lifecycle(asset) === "Active").length)} active · ${stats("unknown",assets.filter(asset => lifecycle(asset) === "Unknown").length)} lifecycle unknown`, "portfolio", "", count ? 1 : 0),
      metric("Owner attestations", `${attested.toLocaleString()} / ${count.toLocaleString()}`, "Accepted by an accountable reviewer", "owner", "green", count ? attested / count : 0),
      metric("Open reviews", open.toLocaleString(), `${stats("closed",findings.filter(finding => finding.status === "Closed").length)} closed · outcomes require revalidation`, "review", "orange", open+stats("closed",findings.filter(f=>f.status==="Closed").length) ? open / (open+stats("closed",findings.filter(f=>f.status==="Closed").length)) : 0),
      metric("Renewing in 90 days", renewals.toLocaleString(), `${missingDates} assets with renewal date unknown`, "calendar", "", count ? renewals / count : 0),
    );
  }
  function render() {
    if (!state.data) return;
    const data = state.data;
    $("#add-asset").hidden = readonly() || state.view!=="portfolio";
    const copy = viewCopy[state.view];
    $("#content").setAttribute("aria-labelledby",'portfolio-'+state.view);
    $("#page-eyebrow").textContent = copy[0];
    $("#page-title").textContent = copy[1];
    $("#page-description").textContent = copy[2];
    document.querySelectorAll("[data-view]").forEach(control => {
      const active = control.dataset.view === state.view;
      control.classList.toggle("active", active);
      control.setAttribute("aria-selected",String(active));
      control.tabIndex=active?0:-1;
      if (active) control.setAttribute("aria-current", "page");
      else control.removeAttribute("aria-current");
    });
    $("#review-count").textContent = (data.paged?data.open_reviews:data.findings.filter(isOpen).length).toLocaleString();
    $("#admin-link").hidden = String(data.user?.role).toLowerCase() !== "admin";
    const banner = $("#environment-banner");
    const viewReadOnly=readonly(state.view==="approvals"?"approvals.respond":"portfolio.write");
    banner.hidden = !data.demo && !data.local_mode && !viewReadOnly;
    banner.textContent = [data.demo ? "DEMO WORKSPACE · Illustrative records only. Decisions made here do not change production systems." : "", data.local_mode ? "LOCAL MODE · Authentication is disabled for this local workspace." : "", viewReadOnly ? "READ-ONLY ACCESS · You can inspect records and export reports. Feature permission is required to save decisions." : ""].filter(Boolean).join(" ");
    const primaryExport = $("#primary-export");
    const reviews = state.view === "reviews" || state.view === "quality";
    primaryExport.href = reviews ? "/api/reports/findings.csv" : "/api/reports/assets.csv";
    primaryExport.replaceChildren(icon("portfolio"), document.createTextNode(reviews ? "Export full reviews" : "Export full portfolio"));
    primaryExport.title = "Download the complete report; workspace filters do not apply.";
    $("#clear-filters").hidden = !state.search && !state.businessUnit && !state.lifecycle && !state.relationship;
    const assets = filteredAssets();
    renderMetrics(assets);
    const content = $("#content");
    window.PortfolioApprovals?.unmount(content);
    content.replaceChildren();
    const approvals=state.view==="approvals";
    document.body.classList.toggle("approvals-view",approvals);
    $("#metrics").hidden=approvals;
    document.querySelector('.filter-bar').hidden=approvals;
    primaryExport.hidden=approvals;
    if(approvals) {
      if(data.permissions?.includes("evidence.read"))window.PortfolioApprovals.mount(content,{api,readOnly:data.read_only===true});
      else content.append(node("p","readonly-note","Entra evidence read permission is required to view SVR alignment tasks."));
    } else if (!(data.paged?data.asset_total:data.assets.length)) {
      content.append(emptyState("Your portfolio starts with a source snapshot.", "Import a completed normalized inventory JSON, optionally paired with its matching executive dashboard JSON. See the service README for staging instructions. Imported evidence remains separate from management decisions.", "docker compose run --rm cli import --sam /imports/sam.json --dashboard /imports/dashboard.json"));
      if (state.view === "quality") content.append(sourceTable());
    } else if (state.view === "reviews") content.append(reviewTable(assets));
    else if (state.view === "renewals") content.append(renewalTable(assets));
    else if (state.view === "quality") renderQuality(content, assets);
    else {
      content.append(portfolioTable(assets));
      if (stats("count",assets.length)) content.append(portfolioOverview(assets));
    }
    const latest = data.paged?parseDate(data.source_latest):data.sources.map(entry => parseDate(entry.completed_at || entry.imported_at)).filter(Boolean).sort((a, b) => b - a)[0];
    const sourceCount=data.paged?data.source_total:data.sources.length;
    $("#source-summary").textContent = `${sourceCount} source snapshot${sourceCount === 1 ? "" : "s"} · ${latest ? `Latest ${formatDate(latest, true)}` : "No completed import date available"}${assets.length !== data.assets.length ? ` · Showing ${assets.length} of ${data.assets.length} assets` : ""}`;
  }
  function emptyState(title, description, command) {
    const box = node("div", "empty-state");
    append(box, append(node("div", "empty-icon"), icon("portfolio")), node("h2", "", title), node("p", "", description));
    if (command) box.append(node("code", "", command));
    return box;
  }
  function assetCell(asset) {
    const name = assetName(asset);
    const initials = name.split(/\s+/).map(word => word[0]).slice(0, 2).join("").toUpperCase();
    const link = node("a", "asset-name", name);
    link.href = portfolioPath(asset);
    link.addEventListener("click", event => { event.preventDefault(); openPortfolioAsset(asset); });
    const businessLine=effective(asset,"business_unit");
    const unit=node("div","cell-secondary");
    unit.append(present(businessLine)&&window.SamObjects ? window.SamObjects.link({type:"business-unit",id:businessLine,tenant:source(asset).tenant||window.samTenant||"DSUS"},businessLine) : node("span","",display(businessLine)));
    const text = append(node("div"), link, unit);
    if (asset.source_present_in_latest === false) text.append(node("div", "cell-secondary stale-label", "Retained from an older snapshot"));
    return cell(append(node("div", "asset-cell"), node("span", "asset-initial", initials), text));
  }
  function tableHeaders(columns) {
    const head = node("thead");
    const row = node("tr");
    columns.forEach(([label, key]) => {
      const th = node("th");
      th.scope = "col";
      if (key) {
        const control = button(label, "sort-button", () => {
          state.direction = state.sort === key ? -state.direction : 1;
          state.sort = key;
          state.page = 1;
          reloadPage();
          $(`[data-sort="${key}"]`)?.focus();
        });
        control.dataset.sort = key;
        control.append(node("span", "sort-indicator", state.sort === key ? (state.direction === 1 ? "↑" : "↓") : "↕"));
        th.setAttribute("aria-sort", state.sort === key ? (state.direction === 1 ? "ascending" : "descending") : "none");
        th.append(control);
      } else th.textContent = label;
      row.append(th);
    });
    return append(head, row);
  }
  function sortedAssets(assets, defaultKey) {
    if(state.data.paged)return assets;
    const key = defaultKey || state.sort;
    const getter = asset => ({ name: assetName(asset), lifecycle: lifecycle(asset), owner: effective(asset, "business_owner"), renewal: effective(asset, "renewal_date"), notice: management(asset).notice_date, completeness: source(asset).completeness }[key]);
    return [...assets].sort((a, b) => {
      const av = getter(a), bv = getter(b);
      if (!present(av)) return present(bv) ? 1 : 0;
      if (!present(bv)) return -1;
      return String(av).localeCompare(String(bv), undefined, { numeric: true, sensitivity: "base" }) * (defaultKey ? 1 : state.direction);
    });
  }
  function ownerCell(asset) {
    const owner = effective(asset, "business_owner");
    const verified = management(asset).owner_attestation === "Accepted";
    const identity=asset.owners?.business_owner;
    if(list(identity?.owners).length>1){const links=node("span");for(const entry of identity.owners){if(links.children.length)links.append(node("span","","; "));links.append(entry.id&&entry.kind==="user"?directoryLink(entry.user?.name||entry.label,"user",entry.id,source(asset).tenant):node("span","",entry.label));}return cell(links,`${identity.status} · ${verified?"Attestation accepted":"Attestation pending"}`);}
    const candidate=!identity?.id&&list(identity?.candidates).length===1?identity.candidates[0]:null;
    const objectId=identity?.id||candidate?.id;
    const label=objectId?directoryLink(identity?.user?.name||candidate?.name||display(owner),"user",objectId,source(asset).tenant):display(owner);
    return cell(label, `${identity?.status || "Unresolved"} · ` + (verified ? "Attestation accepted" : management(asset).owner_attestation === "Rejected" ? "Attestation rejected" : (present(owner) ? "Attestation pending" : "Needs an accountable owner")));
  }
  function renewalCell(asset) {
    const value = effective(asset, "renewal_date");
    const days = daysUntil(value);
    const note = days === null ? "Date not established" : days < 0 ? `${Math.abs(days)} days past recorded date` : days === 0 ? "Today" : `In ${days} days`;
    return cell(formatDate(value), note, "cell-number");
  }
  function rowAction(asset) {
    const action = button("↗", "row-arrow", () => openPortfolioAsset(asset));
    action.setAttribute("aria-label", `Open ${assetName(asset)} details`);
    return cell(action);
  }
  function tableFooter(left, right) {
    return append(node("div", "table-footer"), node("span", "", left), node("span", "", right));
  }
  function pageRows(rows) {
    if(state.data.paged)return rows;
    const totalPages = Math.max(1, Math.ceil(rows.length / pageSize));
    state.page = Math.min(Math.max(1, state.page), totalPages);
    return rows.slice((state.page - 1) * pageSize, state.page * pageSize);
  }
  function pagination(total, label) {
    if(state.data.paged)total=state.data.total;
    const pages = Math.max(1, Math.ceil(total / pageSize));
    const navigation = node("nav", "pagination");
    navigation.setAttribute("aria-label", `${label} pagination`);
    const start = total ? (state.page - 1) * pageSize + 1 : 0;
    navigation.append(node("span", "pagination-range", `Showing ${start}–${Math.min(state.page * pageSize, total)} of ${total.toLocaleString()}`));
    const controls = node("div", "pagination-controls");
    const navigate = (page, direction) => {
      state.page = page;
      reloadPage();
      const target = $(`[data-page-action="${direction}"]`);
      if (target && !target.disabled) target.focus();
      else $(".page-status")?.focus();
    };
    const previous = button("Previous", "button button-quiet pagination-button", () => navigate(state.page - 1, "previous"));
    previous.disabled = state.page <= 1;
    previous.dataset.pageAction = "previous";
    const next = button("Next", "button button-quiet pagination-button", () => navigate(state.page + 1, "next"));
    next.disabled = state.page >= pages;
    next.dataset.pageAction = "next";
    const status = node("span", "page-status", `Page ${state.page} of ${pages}`);
    status.tabIndex = -1;
    append(controls, previous, status, next);
    return append(navigation, controls);
  }
  const gridAction={key:'action',label:'Details',get:()=>'',sortable:false,filterable:false};
  function gridRows(key,columns,rows){return window.SamTable?.configure(key,columns.map(c=>Array.isArray(c)?{key:c[0],label:c[1],get:c[2],type:c[3]}:c),rows,()=>{state.page=1;reloadPage();},!!state.data?.paged)||rows;}
  function gridEmpty(container,key,title){if(window.SamTable)container.append(window.SamTable.toolbar(key));return append(container,emptyState(title,'Change or clear filters to see more records.'));}
  function portfolioTable(assets) {
    assets=gridRows('portfolio',[['name','Application / business unit',a=>assetName(a)+' '+(effective(a,'business_unit')||'')],['lifecycle','Lifecycle',lifecycle],['owner','Business owner',a=>effective(a,'business_owner')],['mapping','Entra mapping',a=>management(a).mapping_status],['cost','Recorded annual cost',a=>source(a).annual_cost,'number'],['renewal','Renewal date',a=>effective(a,'renewal_date')],gridAction],sortedAssets(assets));
    const container = card("Software portfolio", "Source evidence and management decisions, in one view.", node("span", "small-label", `${rowTotal(assets)} assets`));
    if (!assets.length) return gridEmpty(container,"portfolio","No software matches these filters.");
    const table = node("table");
    table.setAttribute("aria-label", "Software portfolio");
    table.append(tableHeaders([["Application / business unit", "name"], ["Lifecycle", "lifecycle"], ["Business owner", "owner"], ["Entra mapping"], ["Recorded annual cost"], ["Renewal date", "renewal"], ["Details"]]));
    const body = node("tbody");
    pageRows(assets).forEach(asset => {
      const src = source(asset), managed = management(asset);
      const row = node("tr");
      append(row, assetCell(asset), cell(pill(lifecycle(asset)), `Inventory: ${display(src.sam_status)}`), ownerCell(asset), cell(pill(managed.mapping_status || "Unreviewed"), managed.mapping_status==="Accepted"?`${list(asset.technical_evidence?.applications).length} applications · ${number(asset.technical_evidence?.active_users_30d)} active users / 30d`:`Source: ${display(src.match_status)}`), cell(money(asset), `${display(src.cost_basis)} basis`, "cell-number"), renewalCell(asset), rowAction(asset));
      body.append(row);
    });
    append(container, append(node("div", "table-scroll"), append(table, body)), pagination(assets.length, "Portfolio"), tableFooter(`${rowTotal(assets)} assets match · Select an application to review its record`, "Costs retain their source currency and basis; no blended total."));
    window.SamTable?.attach(table,"portfolio");
    return container;
  }
  function portfolioOverview(assets) {
    const grid = node("div", "overview-grid");
    const distribution = card("Lifecycle distribution", "Management stages for the current selection.");
    const body = node("div", "card-body");
    lifecycles.forEach(stage => {
      const count = state.data.paged?Number(state.data.stats.lifecycle?.[stage]||0):assets.filter(asset => lifecycle(asset) === stage).length;
      const fill = node("div", "distribution-fill");
      fill.style.width = `${count / Math.max(1,stats("count",assets.length)) * 100}%`;
      if (stage === "Retiring") fill.style.backgroundColor = "var(--orange)";
      if (stage === "Unknown") fill.style.backgroundColor = "var(--muted)";
      body.append(append(node("div", "distribution-row"), node("span", "", stage), append(node("div", "distribution-bar"), fill), node("span", "distribution-count", count)));
    });
    distribution.append(body);
    const signals = card("Next decisions", "A focused starting point for portfolio owners.");
    const signalBody = node("div", "card-body");
    const signal = (title, description, count) => append(node("div", "signal-row"), append(node("div"), node("span", "", title), node("p", "", description)), node("span", "signal-number", count));
    append(signalBody,
      signal("Confirm accountable owners", "Assets without an accepted owner attestation", stats("count",assets.length)-stats("attested",assets.filter(asset => management(asset).owner_attestation === "Accepted").length)),
      signal("Validate application mappings", "Assets without an accepted or inapplicable mapping", stats("unmapped",assets.filter(asset => !["Accepted", "Not applicable"].includes(management(asset).mapping_status)).length)),
      signal("Establish lifecycle stage", "Unknown stages require a management decision", stats("unknown",assets.filter(asset => lifecycle(asset) === "Unknown").length)));
    signals.append(signalBody);
    return append(grid, distribution, signals);
  }
  function reviewTable(assets) {
    const all = filteredFindings(assets);
    let findings = all.filter(finding => state.reviewStatus === "all" || (state.reviewStatus === "open" ? isOpen(finding) : finding.status === state.reviewStatus));
    findings=gridRows('reviews',[['title','Finding / application',f=>(f.title||f.rule)+' '+(assetById(f.asset_id)?assetName(assetById(f.asset_id)):f.asset_id)],['severity','Priority',f=>f.severity],['status','Status',f=>f.status],['assignee','Assignee',f=>f.assignee],['due','Due date',f=>f.due_date],gridAction],findings);
    const toolbar = node("div", "review-toolbar");
    const label = node("label", "", "Status");
    label.htmlFor = "review-status";
    const select = node("select");
    select.id = "review-status";
    select.add(new Option("Open reviews", "open"));
    select.add(new Option("All statuses", "all"));
    reviewStatuses.forEach(status => select.add(new Option(status, status)));
    select.value = state.reviewStatus;
    select.addEventListener("change", () => { state.reviewStatus = select.value; state.page = 1; reloadPage(); $("#review-status")?.focus(); });
    append(toolbar, label, select);
    const container = card("Review queue", "Every outcome remains open until it is revalidated and closed.", toolbar);
    if (!findings.length) return gridEmpty(container,"reviews","No reviews in this view.");
    const table = node("table");
    table.setAttribute("aria-label", "Review queue");
    table.append(tableHeaders([["Finding / application"], ["Priority"], ["Status"], ["Assignee"], ["Due date"], ["Action"]]));
    const body = node("tbody");
    pageRows(findings).forEach(finding => {
      const asset = assetById(finding.asset_id);
      const description = append(node("div", "finding-title"), node("strong", "", finding.title || finding.rule), node("small", "", asset ? assetName(asset) : display(finding.asset_id)));
      const severity = display(finding.severity);
      const tone = ({ critical: "red", high: "red", medium: "amber", low: "blue" })[severity.toLowerCase()];
      const days = daysUntil(finding.due_date);
      append(body, append(node("tr"), cell(description), cell(pill(severity, tone)), cell(pill(finding.status)), cell(display(finding.assignee)), cell(formatDate(finding.due_date), days !== null && days < 0 && isOpen(finding) ? "Overdue" : ""), cell(button(readonly("reviews.write") ? "View review" : "Review →", "text-button", () => openFinding(finding.id)))));
    });
    append(container, append(node("div", "table-scroll"), append(table, body)), pagination(findings.length, "Reviews"), tableFooter(`${rowTotal(findings)} reviews match`, "Priority reflects the finding rule; completeness is not a risk score."));
    window.SamTable?.attach(table,"reviews");
    return container;
  }
  function renewalTable(assets) {
    assets=gridRows('renewals',[['name','Application / business unit',a=>assetName(a)+' '+(effective(a,'business_unit')||'')],['renewal','Renewal date',a=>effective(a,'renewal_date')],['notice','Notice deadline',a=>management(a).notice_date],['review','Next review',a=>management(a).next_review_date],['owner','Business owner',a=>effective(a,'business_owner')],['lifecycle','Lifecycle',lifecycle],gridAction],sortedAssets(assets,'renewal'));
    const container = card("Renewal planning", "All selected assets, ordered by their next recorded renewal date.", node("span", "small-label", `${stats("renewals",assets.filter(upcoming).length)} in the next 90 days`));
    if (!assets.length) return gridEmpty(container,"renewals","No renewals match these filters.");
    const table = node("table");
    table.setAttribute("aria-label", "Renewal planning");
    table.append(tableHeaders([["Application / business unit"], ["Renewal date"], ["Notice date"], ["Next review"], ["Business owner"], ["Lifecycle"], ["Details"]]));
    const body = node("tbody");
    pageRows(assets).forEach(asset => {
      const managed = management(asset);
      const noticeDays = daysUntil(managed.notice_date);
      append(body, append(node("tr"), assetCell(asset), renewalCell(asset), cell(formatDate(managed.notice_date), noticeDays !== null && noticeDays < 0 ? "Past recorded notice date" : ""), cell(formatDate(managed.next_review_date)), ownerCell(asset), cell(pill(lifecycle(asset))), rowAction(asset)));
    });
    append(container, append(node("div", "table-scroll"), append(table, body)), pagination(assets.length, "Renewals"), tableFooter("Unknown dates remain visible so owners can establish them.", "Recorded dates are planning inputs; confirm against contract evidence."));
    window.SamTable?.attach(table,"renewals");
    return container;
  }
  function renderQuality(content, assets) {
    const grid = node("div", "quality-grid");
    const qualityCard = (title, value, description) => append(node("section", "card"), append(node("div", "card-body"), node("h3", "", title), node("div", "quality-value", value), node("p", "", description)));
    const gaps = stats("missing",assets.filter(asset => list(source(asset).missing_fields).length > 0).length);
    const warnings = stats("warnings",assets.filter(asset => list(source(asset).source_warnings).length > 0).length);
    const unreviewed = stats("unmapped",assets.filter(asset => !["Accepted", "Not applicable"].includes(management(asset).mapping_status)).length);
    append(grid, qualityCard("Assets with missing source fields", number(gaps), "Based on imported missing-field metadata."), qualityCard("Assets with source warnings", number(warnings), "Warnings stay attached to the source record."), qualityCard("Mappings needing acceptance", number(unreviewed), "Candidate matches require a management review."));
    content.append(grid);
    assets=gridRows('quality',[['name','Application / business unit',a=>assetName(a)+' '+(effective(a,'business_unit')||'')],['completeness','Source completeness',a=>source(a).completeness,'number'],['missing','Missing fields',a=>list(source(a).missing_fields).length,'number'],['warnings','Source warnings',a=>list(source(a).source_warnings).length,'number'],['mapping','Mapping review',a=>management(a).mapping_status],gridAction],sortedAssets(assets));
    const quality = card("Evidence coverage", "Source completeness describes field availability, not security risk or business value.");
    if (!assets.length) gridEmpty(quality,"quality","No assets in this view.");
    else {
      const table = node("table");
      table.setAttribute("aria-label", "Evidence coverage");
      table.append(tableHeaders([["Application / business unit", "name"], ["Source completeness", "completeness"], ["Missing fields"], ["Source warnings"], ["Mapping review"], ["Details"]]));
      const body = node("tbody");
      pageRows(assets).forEach(asset => {
        const src = source(asset);
        const firstWarning = String(list(src.source_warnings)[0] || "");
        const shortWarning = firstWarning.length > 95 ? `${firstWarning.slice(0, 92)}…` : firstWarning;
        const warningCell = cell(list(src.source_warnings).length ? `${src.source_warnings.length} warnings` : "None reported", shortWarning);
        if (firstWarning) warningCell.title = firstWarning;
        const score = present(src.completeness) && Number.isFinite(Number(src.completeness)) ? Number(src.completeness) : null;
        const scoreTone = score === null ? "" : score <= 50 ? "red" : score <= 75 ? "amber" : "green";
        append(body, append(node("tr"), assetCell(asset), cell(pill(completeness(asset), scoreTone)), cell(list(src.missing_fields).length ? `${src.missing_fields.length} fields` : "None reported", list(src.missing_fields).join(", ")), warningCell, cell(pill(management(asset).mapping_status || "Unreviewed")), rowAction(asset)));
      });
      append(quality, append(node("div", "table-scroll"), append(table, body)), pagination(assets.length, "Evidence coverage"));
      window.SamTable?.attach(table,"quality");
    }
    append(content, quality, sourceTable(), append(node("div", "context-note"), node("strong", "", "Read the signals in context"), document.createTextNode("Governance records describe entitlement-management relationships, not effective user access. A missing activity value is unknown, not zero. Source costs retain their currency and basis. Ownership from source attributes remains unverified until attested.")));
  }
  function sourceTable() {
    const container = card("Source snapshots", "Immutable import provenance for the entire workspace; portfolio filters do not apply.", node("span", "small-label", `${state.data.paged?state.data.source_total:state.data.sources.length} imports`));
    if (!state.data.sources.length) return append(container, append(node("div", "card-body"), node("p", "small-label", "No source import has been recorded.")));
    const table = node("table");
    table.setAttribute("aria-label", "Source snapshots");
    table.append(tableHeaders([["Source file / SHA-256"], ["Kind"], ["Import status"], ["Source completion"], ["Imported"]]));
    const body = node("tbody");
    [...state.data.sources].forEach(entry => {
      const filename = append(node("div", "source-filename", display(entry.filename)), node("span", "source-hash", `SHA-256: ${display(entry.sha256)}`));
      filename.title = `SHA-256: ${display(entry.sha256)}`;
      append(body, append(node("tr"), cell(filename), cell(display(entry.kind)), cell(pill(entry.status)), cell(formatDate(entry.completed_at, true)), cell(formatDate(entry.imported_at, true))));
    });
    const scroll=append(node("div", "table-scroll"),append(table,body));scroll.style.maxHeight="32rem";scroll.style.overflow="auto";container.append(scroll);
    if(state.data.paged){const controls=node('nav','pagination');controls.setAttribute('aria-label','Source snapshots pagination');const previous=button('Previous imports','button',()=>{state.sourceOffset=Math.max(0,state.sourceOffset-50);load();}),next=button('Next imports','button',()=>{state.sourceOffset+=50;load();});previous.disabled=state.sourceOffset===0;next.disabled=state.sourceOffset+50>=state.data.source_total;append(controls,previous,node('span','',`${state.sourceOffset+1}–${Math.min(state.sourceOffset+50,state.data.source_total)} of ${state.data.source_total}`),next);container.append(controls);}
    return container;
  }
  function field(label, key, value, options = {}) {
    const wrapper = node("label", `form-field${options.full ? " full" : ""}`);
    wrapper.append(node("span", "", `${label}${options.required ? " *" : ""}`));
    let control;
    if (options.choices) {
      control = node("select");
      options.choices.forEach(choice => control.add(new Option(choice, choice)));
      if (present(value) && !options.choices.includes(value)) control.add(new Option(value, value));
      control.value = value || options.choices[0];
    } else {
      control = node(options.multiline ? "textarea" : "input");
      if (!options.multiline) control.type = options.type || "text";
      control.value = present(value) ? String(value) : "";
      if (options.type === "date") control.value = present(value) ? String(value).slice(0, 10) : "";
    }
    control.name = key;
    control.required = !!options.required;
    if (options.placeholder) control.placeholder = options.placeholder;
    if (options.maxLength) control.maxLength = options.maxLength;
    wrapper.append(control);
    return wrapper;
  }
  function fieldset(title, fields, permission="portfolio.write") {
    const group = node("fieldset", "form-section");
    group.disabled = readonly(permission);
    append(group, node("legend", "", title), append(node("div", "field-grid"), ...fields));
    return group;
  }
  function sourceRow(label, value) {
    return append(node("div", "source-detail"), node("dt", "", label), append(node("dd"),value instanceof Node?value:node("span","",display(value))));
  }
  function booleanValue(value, yes = "Yes", no = "No") {
    if (value === true || String(value).toLowerCase() === "true") return yes;
    if (value === false || String(value).toLowerCase() === "false") return no;
    return display(value);
  }
  function sourceDetails(asset) {
    const src = source(asset);
    return append(node("dl", "source-details"),
      sourceRow("Imported business unit", src.business_unit), sourceRow("Inventory status", src.sam_status),
      sourceRow("Business purpose", src.business_purpose), sourceRow("Security review", src.security_review_status),

      sourceRow("Owner source", src.owner_source), sourceRow("Recorded cost", money(asset)),
      sourceRow("Cost basis", src.cost_basis), sourceRow("Renewal date", formatDate(src.renewal_date)), sourceRow("Renewal basis", src.renewal_basis),
      sourceRow("Total users", number(src.total_users)), sourceRow("Active users / 30d", number(src.active_users_30d)),
      sourceRow("Sign-ins / 30d", number(src.sign_ins_30d)), sourceRow("SCIM", booleanValue(src.scim)),
      sourceRow("Provisioning", src.provisioning_status), sourceRow("Governance link", booleanValue(src.governed, "Relationship recorded", "No relationship recorded")),
      sourceRow("Match status", src.match_status), sourceRow("Source SP IDs", list(src.service_principal_ids).join("\n")),
      sourceRow("Completeness", completeness(asset)), sourceRow("Missing fields", list(src.missing_fields).length ? src.missing_fields.join(", ") : "None reported"),
      sourceRow("Source warnings", list(src.source_warnings).length ? src.source_warnings.join("\n") : "None reported"),
      sourceRow("Tenant",reportLink(src.tenant,`https://entra.microsoft.com/?tenantId=${encodeURIComponent(src.tenant||"")}`)), sourceRow("Source asset ID",reportLink(src.source_asset_id,snapshotUrl(asset))), sourceRow("Source record",reportLink(src.source_record_id,snapshotUrl(asset))), sourceRow("Source row", src.source_row));
  }
  async function catalog(asset) {
    if(!asset)return api("/api/portfolio/catalog");
    const managed=management(asset),ids=new Set([...list(asset.source.service_principal_ids),...list(managed.service_principal_ids),...list(managed.technical_cost_center_ids)]);
    const names=new Set([assetName(asset)]);
    for(const key of ["business_owner","technical_owner"]){
      for(const id of [...list(managed[`${key}_ids`]),managed[`${key}_id`],...list(asset.owners?.[key]?.owners).map(o=>o.id)].filter(Boolean))ids.add(id);
      String(effective(asset,key)||"").split(/[;\r\n]/).map(v=>v.trim()).filter(Boolean).forEach(v=>names.add(v));
    }
    return (await api("/api/portfolio/catalog?"+new URLSearchParams({tenant:asset.source.tenant,ids:JSON.stringify([...ids]),names:JSON.stringify([...names]),limit:200}))).records;
  }
  async function createAsset() {
    try {
      const data=await catalog(),records=data.records;
      const tenants=data.tenants||[...new Set(records.map(r=>r.tenant))];
      if(!tenants.length) throw new Error("No accepted Entra catalog is available. Collect directory evidence before creating a connected portfolio entry.");
      const root=$("#asset-dialog-content");root.replaceChildren();
      $("#asset-dialog-title").textContent="Add portfolio entry";
      const choice=field("Directory tenant","tenant",tenants[0],{choices:tenants});
      append(root,node("p","section-hint","Choose the directory that supplies this entry’s owners and applications."),choice,
        button("Continue","button button-primary",()=>openAsset(null,$("select",choice).value,records)));
      $("#asset-dialog").showModal();
    } catch(error) { showToast(error.message); }
  }
  function directoryPicker(label,kind,tenant,records,selected,multiple,onChange) {
    return window.DirectoryPicker.create({label,kind,tenant,records,selected,multiple,onChange,lookup:async(q,ids)=>{
      const data=await api("/api/portfolio/catalog?"+new URLSearchParams({kind,tenant,q,ids:JSON.stringify(ids),limit:ids.length?200:20}));
      for(const row of data.records){const i=records.findIndex(r=>r.kind===row.kind&&r.id===row.id);if(i<0)records.push(row);else records[i]=row;}return data;
    }});
  }
  function directoryLink(label,kind,id,tenant) {
    const link=node("a","",label);link.href=readonly("evidence.read")&&window.EntraLinks?.href(kind,id,tenant)||`/objects?${new URLSearchParams({type:kind,id,tenant})}`;link.target="_blank";link.rel="noopener noreferrer";return link;
  }
  const isAdmin=()=>state.data?.user?.role==="admin";
  function reportLink(label,href) {if(!href)return node("span","",display(label));const a=node("a","",display(label));a.href=href;a.target="_blank";a.rel="noopener noreferrer";return a;}
  function snapshotUrl(asset) {return `/api/portfolio/snapshots/${encodeURIComponent(asset.snapshot_id||"")}?${new URLSearchParams({asset_id:asset.id})}`;}
  function rawLink(sourceId,id,label) {const collections={enterprise:"Resources",provisioning:"Resources",access:"Records",assignments:"Records",users:"Users",groups:"Resources",sam:"SoftwareAssets"};return reportLink(label,`/service/sources?${new URLSearchParams({source:sourceId,collection:collections[sourceId]||"",q:id||""})}`);}
  function renderTechnical(container,current,tenant,draft=false) {
    container.replaceChildren();
    if(!current){container.append(node("p","section-hint","Select an Entra application to show access and technical evidence."));return;}
    container.append(node("p","section-hint",draft?"Preview of the current selection. Save to keep changes to the connections.":current.mapping_basis));
    container.append(append(node("dl","source-details"),sourceRow("Assigned people (distinct)",number(current.total_users)),sourceRow("Active users / 30d",number(current.active_users_30d)),sourceRow("Sign-ins / 30d",number(current.sign_ins_30d))));
    if(!list(current.applications).length)container.append(node("p","section-hint","No included applications. Select apps or change a rejected/not-applicable mapping."));
    for(const app of list(current.applications)) {
      const id=app.service_principal_id,row=node("section","application-evidence");
      row.append(node("h4","",app.enterprise?.DisplayName||id));
      const links=node("div","evidence-report-links");
      if(!readonly("evidence.read"))append(links,reportLink("Application report",`/it?${new URLSearchParams({service_principal:id,tenant})}`),reportLink("People & activity report",`/objects?${new URLSearchParams({type:"application",id,tenant})}`));
      append(links,reportLink("Open in Entra ↗",window.EntraLinks?.href("application",id,tenant)));
      if(isAdmin())append(links,rawLink("enterprise",id,"Application source"),rawLink("provisioning",id,"Assignment / provisioning source"),rawLink("access",id,"Activity source"));
      row.append(links,append(node("dl","source-details"),sourceRow("SSO mode",app.enterprise?.SsoType),sourceRow("Assignment reach",Array.isArray(app.provisioning?.UserIds)?number(new Set(app.provisioning.UserIds).size):"Unknown"),sourceRow("Provisioning jobs",number(app.provisioning?.JobCount)),sourceRow("Sign-ins / 30d",number(app.activity?.SignIns))));
      container.append(row);
    }
    for(const [id,receipt] of Object.entries(current.sources||{}).filter(([id,v])=>["enterprise","provisioning","access"].includes(id)&&v.contract_version===2)) {
      const line=node("p","section-hint");line.append(isAdmin()?rawLink(id,"",id):node("span","",id),node("span","",` · Collected ${formatDate(receipt.collected_at,true)}`));container.append(line);
    }
  }
  function openContractInspector(host,asset) {
    if(!isAdmin()||!state.data.permissions.includes("contracts.read"))return;
    if(host.querySelector(".api-inspector"))return;
    const pane=node("div","api-inspector");pane.setAttribute("role","dialog");pane.setAttribute("aria-label","Live API contracts and source lineage");pane.tabIndex=-1;
    const previousFocus=document.activeElement;
    const body=node("div"),close=()=>{clearTimeout(timer);pane.remove();previousFocus?.focus();};let timer;
    append(pane,append(node("div","inspector-heading"),node("h2","","API contracts & sources"),button("Close","button",close)),node("p","section-hint","Current server contracts and accepted source receipts, refreshed every 10 seconds. Request history below covers this page session."),body);host.append(pane);pane.focus();
    pane.addEventListener("keydown",e=>{if(e.key==="Escape"){e.preventDefault();e.stopPropagation();close();}});
    const alive=()=>pane.isConnected&&(!asset||$("#asset-dialog").open);
    async function refresh(){
      if(!alive())return;
      try {const data=await api("/api/portfolio/contracts");if(!alive())return;body.replaceChildren(node("p","section-hint",`Observed ${formatDate(data.observed_at,true)}`));
        for(const component of data.components){const section=append(node("section","inspector-section"),node("h3","",component.name));
          for(const call of component.calls){const c=data.contracts.find(c=>`${c.method} ${c.route}`===call);section.append(node("p","",`${call} · ${c?.title||""} · ${c?.permission||""}`));}
          section.append(node("p","section-hint",`Database: ${component.storage.join(", ")}`));body.append(section);
        }
        for(const contract of data.source_contracts){const receipt=data.sources.find(r=>r.id===contract.id);const section=append(node("details","inspector-section"),node("summary","",`${contract.id} · ${receipt?.status||"No receipt"}`),rawLink(contract.id,"","Open source report"),node("p","",`${contract.upstream} → ${contract.collection} → ${contract.api}`));
          section.append(node("pre","",JSON.stringify({graph:contract.graph_endpoints,dependencies:contract.dependencies,shaping:contract.shaping,receipt},null,2)));body.append(section);}
        const trace=append(node("section","inspector-section"),node("h3","","This page’s API calls"));
        requestTrace.filter(r=>r.path!=="/api/portfolio/contracts").slice(0,30).forEach(r=>{const parts=r.path.split("?")[0].split("/"),contract=data.contracts.find(c=>c.method===r.method&&c.route.split("/").length===parts.length&&c.route.split("/").every((v,i)=>v.startsWith(":")||v===parts[i]));trace.append(node("p","",`${r.at} · ${state.data.user.name} · ${contract?.title||"API request"} · ${r.method} ${r.path} · ${r.status} · ${r.duration_ms} ms`));});body.append(trace);
        body.append(reportLink("Server request audit","/access"),node("p","section-hint",asset?`Portfolio record: ${asset.id}`:"Portfolio workspace"));
      }catch(error){if(pane.isConnected)body.replaceChildren(node("p","form-error",error.message));}
      if(alive())timer=setTimeout(refresh,10000);
    }
    refresh();
  }
  async function openAsset(id,tenant,loadedCatalog) {
    const creating=!id;
    let detail;
    if(!creating&&state.data.paged){try{detail=await api('/api/assets/'+encodeURIComponent(id));state.detailCache.set(String(detail.asset.id),detail);id=detail.asset.id;}catch(error){showToast(error.message);return;}}
    const asset = creating?{id:crypto.randomUUID(),version:0,source:{origin:"Manual",tenant,name:"New portfolio entry"},management:{lifecycle:"Unknown",criticality:"Unknown",business_owner:"",technical_owner:"",purpose:"",renewal_date:"",notice_date:"",next_review_date:"",owner_attestation:"Unverified",mapping_status:"Unreviewed",service_principal_ids:[]}}:(detail?.asset||assetById(id));
    if (!asset) return;
    state.assetId = asset.id;
    let directory=[];
    try { directory=loadedCatalog || await catalog(asset); } catch(error) { showToast(`Directory choices unavailable: ${error.message}`); }
    if(state.assetId!==asset.id)return;
    const managed = management(asset);
    $("#asset-dialog-title").textContent = assetName(asset);
    const root = $("#asset-dialog-content");
    root.replaceChildren();
    const form=node("form","asset-workspace-form");form.setAttribute("aria-label","Asset management decisions");
    const grid=node("div","asset-panel-grid"),toolbar=node("div","asset-workspace-toolbar");
    const panel=(id,title,...content)=>{const card=append(node("section","asset-panel"),node("h3","",title),...content);card.dataset.panelId=id;card.dataset.panelTitle=title;return card;};
    const technical=node("div","portfolio-technical");technical.setAttribute("aria-live","polite");renderTechnical(technical,asset.technical_evidence,asset.source.tenant);
    const status=node("p","section-hint");status.setAttribute("aria-live","polite");
    const snapshot=detail?.snapshot||state.data.sources.find(entry=>String(entry.id)===String(asset.snapshot_id));
    const historical=append(node("details","historical-source"),node("summary","","Open original import and warnings"),node("p","section-hint","Historical import values; current assignments and activity are in Access & technical evidence."),sourceDetails(asset));
    if(snapshot)historical.append(append(node("dl","source-details"),sourceRow("Snapshot",reportLink(snapshot.id,snapshotUrl(asset))),sourceRow("File",reportLink(snapshot.filename,snapshotUrl(asset))),sourceRow("Source completed",formatDate(snapshot.completed_at,true)),sourceRow("Imported",formatDate(snapshot.imported_at,true)),sourceRow("SHA-256",snapshot.sha256)));
    const provenance=panel("source","Original source & provenance",reportLink("Open retained source report",snapshotUrl(asset)),historical);
    if(creating)provenance.replaceChildren(node("h3","","Original source & provenance"),node("p","section-hint","A new entry receives its manual provenance when saved."));
    if(isAdmin()&&asset.source.source_asset_id)provenance.append(rawLink("sam",asset.source.source_asset_id,"Find source asset in the data explorer"));
    const related=detail?.findings||state.data.findings.filter(f=>String(f.asset_id)===String(asset.id));
    const reviews=panel("reviews","Related reviews");related.forEach(f=>reviews.append(button(f.title||f.rule,"text-button",()=>openFinding(f.id))));if(!related.length)reviews.append(node("p","section-hint","No review findings for this entry."));
    const ownerFields={};
    const sourceApps=list(asset.source.service_principal_ids);
    const exactApps=list(directory).filter(record=>record.kind==="application"&&String(record.tenant)===String(asset.source.tenant)&&catalogName(record.name)===catalogName(assetName(asset)));
    const inferredApps=sourceApps.length?sourceApps:(exactApps.length===1?[exactApps[0].id]:[]);
    const selectedApps=[...list(managed.service_principal_ids)];
    const initialApps=selectedApps.length?selectedApps:inferredApps;
    let applicationIds=initialApps;
    let previewSequence=0;
    const updateTechnical=async()=>{
      const ticket=++previewSequence,decision=form.querySelector("[name=mapping_status]").value;
      const ids=["Rejected","Not applicable"].includes(decision)?[]:applicationIds.length?applicationIds:list(asset.source.service_principal_ids);
      technical.replaceChildren(node("h3","","Current linked technical evidence"),node("p","section-hint","Updating evidence for this selection…"));
      try {
        const current=await api(`/api/portfolio/preview?${new URLSearchParams({tenant:asset.source.tenant,applications:ids.join(",")})}`);
        if(ticket!==previewSequence)return;
        renderTechnical(technical,current,asset.source.tenant,JSON.stringify(applicationIds)!==JSON.stringify(selectedApps));
        status.textContent=`Evidence refreshed ${new Date().toLocaleTimeString()}. Counts use accepted collection data.`;
        if(decision!=="Accepted")technical.prepend(node("p","section-hint",decision==="Unreviewed"?"Selected applications are visible; mapping review is pending.":"This mapping decision excludes application relationships."));
      } catch(error) {if(ticket===previewSequence)technical.replaceChildren(node("h3","","Current linked technical evidence"),node("p","form-error",`Preview unavailable: ${error.message}`));}
    };
    const ownerPicker=(key,label)=>{
      const resolved=asset.owners?.[key]||{},entries=list(resolved.owners),shell=node("div","catalog-assignment");
      let ids=Array.isArray(managed[`${key}_ids`])?[...managed[`${key}_ids`]]:entries.length?entries.filter(o=>o.kind==="user"&&o.id).map(o=>o.id):[managed[`${key}_id`]||resolved.id].filter(Boolean);
      let centers=key==="technical_owner"?(Array.isArray(managed.technical_cost_center_ids)?[...managed.technical_cost_center_ids]:entries.filter(o=>o.kind==="cost_center"&&o.id).map(o=>o.id)):[];
      ownerFields[key]={changed:false,ids:[...ids],centers:[...centers],unresolved:entries.some(o=>!o.id)};
      const change=()=>{const people=ids.map(id=>directory.find(r=>r.kind==="user"&&r.id===id)),costs=centers.map(id=>directory.find(r=>r.kind==="cost_center"&&r.id===id));ownerFields[key]={ids:[...ids],centers:[...centers],id:ids.length===1?ids[0]:"",label:[...people.map(r=>r?.upn||r?.name||""),...costs.map(r=>"Cost center: "+(r?.name||r?.id||""))].filter(Boolean).join("; "),changed:true};status.textContent="Unsaved owner changes.";if(key==="business_owner")form.querySelector("[name=owner_attestation]").value="Unverified";};
      shell.append(node("p","readonly-note",`Inventory / current owners: ${effective(asset,key)||"Not recorded"}. Add all accountable owners; unresolved names remain evidence until you explicitly replace this owner list.`));
      shell.append(directoryPicker(label,"user",asset.source.tenant,directory,ids,true,selected=>{ids=selected;change();}));
      if(key==="technical_owner")shell.append(directoryPicker("Technical owner cost centers","cost_center",asset.source.tenant,directory,centers,true,selected=>{centers=selected;change();}));
      return shell;
    };
    const unit=field("Business unit","business_unit",effective(asset,"business_unit"),{full:true});
    const unitOptions=node("datalist");unitOptions.id=`business-units-${asset.id}`;
    [...new Set(state.data.assets.map(a=>effective(a,"business_unit")).filter(present))].sort().forEach(v=>unitOptions.append(new Option(v,v)));$("input",unit).setAttribute("list",unitOptions.id);unit.append(unitOptions,node("small","section-hint","Choose an existing unit or type a new one. Save to apply the change."));
    const entry=panel("entry","Portfolio entry",fieldset("Business details",[field("Name","name",creating?"":assetName(asset),{required:true,full:true}),unit,field("Business purpose","purpose",managed.purpose,{multiline:true,full:true})]));
    const apps=panel("applications","Connected Entra applications");
    const applications=fieldset("Application connections",[field("Mapping review","mapping_status",managed.mapping_status||"Unreviewed",{choices:["Unreviewed","Accepted","Rejected","Not applicable"],full:true})]);
    const renderApplicationPicker=()=>{
      const picker=directoryPicker("Applications","application",asset.source.tenant,directory,applicationIds,true,ids=>{applicationIds=ids;const decision=form.querySelector("[name=mapping_status]");if(decision)decision.value=ids.length?"Unreviewed":"Rejected";updateTechnical();});
      applications.prepend(picker);
    };
    const linkedApps=applicationIds.map(id=>list(directory).find(item=>item.kind==="application"&&String(item.id)===String(id))).filter(Boolean);
    if(linkedApps.length&&!creating){
      const summary=append(node("div","catalog-assignment-current"),node("strong","","Connected catalog applications"));
      linkedApps.forEach(app=>summary.append(directoryLink(app.name||app.app_id,"application",app.id,asset.source.tenant)));
      summary.append(node("span","section-hint",sourceApps.length?"Mapped from retained source evidence. Use Change to override it.":"Exact catalog name match. Use Change to override it."),button("⚙ Change","button button-quiet",()=>{summary.remove();renderApplicationPicker();}));
      applications.prepend(summary);
    } else renderApplicationPicker();
    apps.append(applications);
    const owners=panel("owners","Owners & lifecycle",fieldset("Accountable owners",[ownerPicker("business_owner","Business owners"),ownerPicker("technical_owner","Technical owners"),field("Owner attestation","owner_attestation",managed.owner_attestation||"Unverified",{choices:["Unverified","Accepted","Rejected"]}),field("Lifecycle","lifecycle",lifecycle(asset),{choices:[lifecycle(asset),...(lifecycleTransitions[lifecycle(asset)]||[])]}),field("Business criticality","criticality",managed.criticality||"Unknown",{choices:["Unknown","Low","Medium","High","Critical"]})]));
    const planning=panel("planning","Planning",fieldset("Dates",[field("Renewal date","renewal_date",managed.renewal_date,{type:"date"}),field("Notice deadline","notice_date",managed.notice_date,{type:"date"}),field("Next review date","next_review_date",managed.next_review_date,{type:"date"})]));
    const decision=panel("decision","Decision evidence",fieldset("Save rationale",[field("Reason for this change","decision_reason","",{multiline:true,full:true,required:true}),field("Evidence reference","evidence_ref","",{full:true,required:true,placeholder:"Report URL, ticket, contract or review reference"})]));
    if(/^https?:\/\//i.test(managed.evidence_ref||""))decision.append(reportLink("Open saved evidence reference",managed.evidence_ref));
    const actions=node("div","evidence-actions"),refresh=button("Refresh evidence","button",updateTechnical);actions.append(refresh);
    const access=panel("technical","Access & technical evidence",actions,status,technical);
    if(isAdmin()) {
      const collectionStatus=node("p","section-hint"),launch=button("Collect latest Entra data","button",async()=>{
        launch.disabled=true;
        actions.querySelector(".collection-plan")?.remove();
        try {
          const current=await api("/service/api/delta"),running=current.runs.find(r=>["Queued","Running"].includes(r.status));
          if(running){collectionStatus.textContent="A collection is already running. Follow it in Collection service.";return;}
          const plan=await api("/service/api/delta/plan?sources=provisioning,access");
          const prompt=append(node("div","collection-plan"),node("p","",`Collect ${plan.sources.join(" → ")} across their full directory scope, including required prerequisites. This is not limited to this portfolio item.`));
          prompt.append(button("Start collection","button button-primary",async()=>{prompt.replaceChildren(node("p","","Starting collection…"));try{const run=await api("/service/api/delta",{method:"POST",body:JSON.stringify({sources:["provisioning","access"]})});prompt.replaceChildren(reportLink("Follow collection status","/service"));poll(run.run_id);}catch(e){prompt.replaceChildren(node("p","form-error",e.message));}}),button("Cancel","button",()=>prompt.remove()));actions.append(prompt);
        }catch(e){collectionStatus.textContent=e.message;}finally{launch.disabled=false;}
      });
      const poll=async runId=>{if(!root.contains(form)||!$("#asset-dialog").open)return;try{const d=await api(`/service/api/delta/${encodeURIComponent(runId)}`);collectionStatus.textContent=`${d.run.status} · ${d.run.source_id||""} · ${d.run.stage||""} · ${d.run.message||""}`;if(d.run.status==="Succeeded"){await updateTechnical();return;}if(!["Queued","Running"].includes(d.run.status))return;}catch(e){collectionStatus.textContent=`Status unavailable: ${e.message}`;}setTimeout(()=>poll(runId),10000);};
      append(actions,launch,reportLink("Collection service","/service"));access.append(collectionStatus);
    }
    append(grid,apps,access,entry,owners,planning,decision,provenance,reviews);
    if(!creating&&!readonly("evidence.read")){
      const shadow=panel("shadow-ai","Linked Shadow AI applications"),rows=node("div");shadow.append(node("p","section-hint","Reviewed links from the Shadow AI catalog. Open an app to review its Entra and asset relationships."),rows);grid.append(shadow);
      const loadShadow=async(offset=0)=>{rows.replaceChildren(node("p","section-hint","Loading linked applications…"));try{const data=await api(`/api/shadow-ai/relationships?${new URLSearchParams({asset_id:asset.id,offset})}`);if(state.assetId!==asset.id)return;rows.replaceChildren();for(const r of list(data.records)){const item=node("section","application-evidence");item.append(reportLink(r.app_name||`Shadow AI app ${r.app_id}`,`/shadow-ai?${new URLSearchParams({app:r.app_id,tab:"apps",workspace:window.samTenant||"DSUS"})}`),node("p","section-hint",`Reviewed · Version ${r.version} · ${r.updated_by} · ${r.reason}`),node("p","section-hint",r.evidence));rows.append(item);}if(!data.records.length)rows.append(node("p","section-hint","No reviewed Shadow AI links for this asset."));if(offset>0)rows.append(button("Previous","button",()=>loadShadow(Math.max(0,offset-100))));if(data.next_offset!==null)rows.append(button("Next","button",()=>loadShadow(data.next_offset)));}catch(e){rows.replaceChildren(node("p","form-error",`Shadow AI links unavailable: ${e.message}`),button("Retry","button",()=>loadShadow(offset)));}};loadShadow();
    }
    if(!creating&&state.data.permissions?.includes("evidence.read")&&window.PortfolioApprovals){const approvals=node("div");grid.append(panel("approvals","Approved SVR alignments",approvals));window.PortfolioApprovals.assetPane(approvals,asset.id,api);}
    const audit=node("section","audit-section");audit.append(node("p","audit-empty","Loading audit history…"));grid.append(panel("audit","Change history",audit));
    append(form,grid);
    const layout=window.AssetWorkspace.mount(grid,`sam.asset-layout.v1:${state.data.user?.name||"local"}`);
    append(toolbar,node("span","section-hint",`Version ${asset.version} · Drag a section handle to arrange your workspace.`),button("Reset layout","button",()=>layout.reset()));
    if(isAdmin()&&state.data.permissions.includes("contracts.read"))toolbar.append(button("API contracts & sources","button",()=>openContractInspector(root,asset)));
    root.append(toolbar,form);
    form.querySelector("[name=mapping_status]").addEventListener("change",updateTechnical);
    if(!selectedApps.length&&initialApps.length) updateTechnical();
    const help=node("p","required-note","Selections show accepted source evidence immediately. Save records your changes and review decisions. Refresh evidence reads the database; Collect latest Entra data starts a separate collection.");
    const errorBox = node("div", "form-error");
    errorBox.hidden = true;
    errorBox.setAttribute("role", "alert");
    const submit = node("button", "button button-primary", "Save management decision");
    submit.type = "submit";
    submit.disabled = readonly();
    append(form, help, errorBox, append(node("div", "form-actions"), node("span", "small-label", "* Required"), submit));
    form.addEventListener("submit", async event => {
      event.preventDefault();
      if (readonly()) return;
      const values = Object.fromEntries(new FormData(form));
      const reason = values.decision_reason.trim();
      const evidenceRef = values.evidence_ref.trim();
      if (!reason || !evidenceRef) { errorBox.textContent = "A reason and evidence reference are required."; errorBox.hidden = false; return; }
      const updated = { ...managed, ...values, service_principal_ids: applicationIds };
      for(const [key,value] of Object.entries(ownerFields)) {
        if(!value.changed){
          if(key==="business_owner"&&updated.owner_attestation==="Accepted"&&managed.owner_attestation!=="Accepted"){
            if(value.unresolved){errorBox.textContent="Resolve all imported business owners before accepting attestation.";errorBox.hidden=false;return;}
            updated.business_owner_ids=value.ids;
          }
          continue;
        }
        updated[key]=value.label;updated[`${key}_id`]=value.id;updated[`${key}_ids`]=value.ids;
        if(key==="technical_owner")updated.technical_cost_center_ids=value.centers;
      }
      submit.disabled = true;
      submit.textContent = "Saving…";
      errorBox.hidden = true;
      try {
        const saved=await api(creating?"/api/assets":`/api/assets/${encodeURIComponent(asset.id)}`, { method: creating?"POST":"PATCH", body: JSON.stringify(creating?{request_id:asset.id,tenant:asset.source.tenant,management:updated,reason,evidence:evidenceRef}:{ version: asset.version, management: updated, reason, evidence: evidenceRef }) });
        await load();
        showToast("Portfolio saved. Connected evidence is updated.");
        const savedAsset=assetById(creating?saved.id:asset.id);
        if(savedAsset) openPortfolioAsset(savedAsset, true);
      } catch (error) { errorBox.textContent = error.message; errorBox.hidden = false; }
      finally { submit.disabled = readonly(); submit.textContent = "Save management decision"; }
    });
    const dialog = $("#asset-dialog");
    if (!dialog.open) dialog.showModal();
    if(creating) { audit.remove();return; }
    try {
      const entries = await api(`/api/audit?asset_id=${encodeURIComponent(asset.id)}`);
      if (String(state.assetId) !== String(asset.id)) return;
      renderAudit(audit, list(entries));
    } catch (error) {
      if (String(state.assetId) === String(asset.id)) audit.replaceChildren(node("h3", "", "Audit trail"), node("p", "audit-empty", `Audit history could not be loaded: ${error.message}`));
    }
  }
  function renderAudit(container, entries) {
    container.replaceChildren(node("h3", "", "Audit trail"));
    if (!entries.length) { container.append(node("p", "audit-empty", "No management changes recorded for this asset.")); return; }
    [...entries].sort((a, b) => (parseDate(b.at)?.getTime() || 0) - (parseDate(a.at)?.getTime() || 0)).forEach(entry => {
      const details = node("details", "audit-entry");
      details.append(node("summary", "", `${formatDate(entry.at, true)} · ${display(entry.actor)} · ${display(entry.action)}`));
      details.append(node("pre", "", JSON.stringify({ before: entry.before, after: entry.after, ...(entry.reason ? { reason: entry.reason } : {}), ...(entry.evidence ? { evidence: entry.evidence } : {}) }, null, 2)));
      container.append(details);
    });
  }
  function openFinding(id) {
    const finding = state.data.findings.find(entry => String(entry.id) === String(id));
    if (!finding) return;
    const asset = assetById(finding.asset_id);
    $("#finding-dialog-title").textContent = finding.title || finding.rule || "Review finding";
    const root = $("#finding-dialog-content");
    root.replaceChildren();
    root.append(append(node("div", "review-context"), node("strong", "", asset ? assetName(asset) : display(finding.asset_id)), node("p", "", `Rule: ${display(finding.rule)} · Priority: ${display(finding.severity)} · Version ${finding.version}`)));
    if (readonly("reviews.write")) root.append(node("p", "readonly-note", "Read-only access. Review write permission is required to assign this review and record an outcome."));
    const form = node("form");
    form.setAttribute("aria-label", "Finding review decision");
    const next = Array.isArray(finding.allowed_next_statuses) ? finding.allowed_next_statuses : (reviewTransitions[finding.status] || []);
    append(form, fieldset("Review decision", [
      field("Status", "status", finding.status, { choices: [...new Set([finding.status, ...next])] }),
      field("Assignee", "assignee", finding.assignee),
      field("Due / exception expiry date", "due_date", finding.due_date, { type: "date", full: true }),
      field("Decision / rationale", "decision", finding.decision, { multiline: true, full: true, required: true }),
      field("Evidence reference", "evidence", finding.evidence, { multiline: true, full: true, required: true, placeholder: "Review evidence, ticket, or verification result" }),
    ], "reviews.write"));
    form.append(node("p", "required-note", "Progress through triage, evidence, SME review, outcome, revalidation, and closure. Exceptions require an assignee and a future expiry date."));
    const errorBox = node("div", "form-error");
    errorBox.hidden = true;
    errorBox.setAttribute("role", "alert");
    const submit = node("button", "button button-primary", "Save review");
    submit.type = "submit";
    submit.disabled = readonly("reviews.write");
    append(form, errorBox, append(node("div", "form-actions"), node("span", "small-label", "* Required"), button("Cancel", "button button-quiet", () => $("#finding-dialog").close()), submit));
    form.addEventListener("submit", async event => {
      event.preventDefault();
      if (readonly("reviews.write")) return;
      const values = Object.fromEntries(new FormData(form));
      Object.keys(values).forEach(key => { values[key] = values[key].trim(); });
      if (!values.decision || !values.evidence) { errorBox.textContent = "A decision and evidence reference are required."; errorBox.hidden = false; return; }
      submit.disabled = true;
      submit.textContent = "Saving…";
      errorBox.hidden = true;
      try {
        await api(`/api/findings/${encodeURIComponent(finding.id)}`, { method: "PATCH", body: JSON.stringify({ version: finding.version, ...values }) });
        $("#finding-dialog").close();
        if ($("#asset-dialog").open) $("#asset-dialog").close();
        await load();
        showToast("Review updated. The decision is recorded in the audit trail.");
      } catch (error) { errorBox.textContent = error.message; errorBox.hidden = false; }
      finally { submit.disabled = readonly("reviews.write"); submit.textContent = "Save review"; }
    });
    root.append(form);
    if (!$("#finding-dialog").open) $("#finding-dialog").showModal();
  }

  document.querySelector('#portfolio-tabs')?.addEventListener('keydown',event=>{
    const tabs=[...document.querySelectorAll('#portfolio-tabs [data-view]')];const index=tabs.indexOf(event.target);
    if(index<0 || !['ArrowLeft','ArrowRight','Home','End'].includes(event.key))return;
    event.preventDefault();const next=event.key==='Home'?0:event.key==='End'?tabs.length-1:(index+(event.key==='ArrowRight'?1:-1)+tabs.length)%tabs.length;tabs[next].click();tabs[next].focus();
  });
  document.querySelectorAll("[data-view]").forEach(control => control.addEventListener("click", () => {
    state.view = control.dataset.view;
    const url=new URL(location.href);url.searchParams.set('view',state.view);history.replaceState(null,'',url);
    state.sort = "name";
    state.direction = 1;
    state.page = 1;
    reloadPage();
  }));
  $("#search").addEventListener("input", event => { state.search = event.target.value; state.page = 1; clearTimeout(state.searchTimer);state.searchTimer=setTimeout(reloadPage,250); });
  $("#business-unit").addEventListener("change", event => { state.businessUnit = event.target.value; state.page = 1; reloadPage(); });
  $("#relationship-filter").addEventListener("change",event=>{state.relationship=event.target.value;state.page=1;reloadPage();});
  $("#lifecycle").addEventListener("change", event => { state.lifecycle = event.target.value; state.page = 1; reloadPage(); });
  $("#clear-filters").addEventListener("click", () => {
    state.search = state.businessUnit = state.lifecycle = state.relationship = "";
    state.page = 1;
    $("#search").value = $("#business-unit").value = $("#lifecycle").value = $("#relationship-filter").value = "";
    reloadPage();
  });
  $("#add-asset").addEventListener("click",createAsset);
  $("#refresh").addEventListener("click", () => {window.PortfolioApprovals?.reset();load(true);});
  document.querySelectorAll(".close-dialog").forEach(control => control.addEventListener("click", () => control.closest("dialog").close()));
  $("#asset-dialog").addEventListener("close",()=>{
    state.assetId=null;
    if(location.pathname.startsWith("/portfolio/")) window.history?.replaceState?.({},"","/");
  });
  document.querySelectorAll("dialog").forEach(dialog => dialog.addEventListener("click", event => {
    const bounds = dialog.getBoundingClientRect();
    if (event.target === dialog && (event.clientX < bounds.left || event.clientX > bounds.right || event.clientY < bounds.top || event.clientY > bounds.bottom)) dialog.close();
  }));
  load().then(loaded => {
    const requested = new URLSearchParams(location.search).get("asset");
    const routed=routePortfolioAsset();
    if (loaded && routed) openAsset(routed.id);
    else if (loaded && state.data.paged){const path=(location.pathname||" ").match(/^\/portfolio\/([^/]+)\/?$/);if(requested||path)openAsset(requested||decodeURIComponent(path[1]));}
    else if (loaded && requested && state.data.assets.some(asset => asset.id === requested)) openAsset(requested);
  });
})();
