"use strict";

(() => {
  const $ = selector => document.querySelector(selector);
  const node = (tag, className, text) => { const element = document.createElement(tag); if (className) element.className = className; if (text !== undefined) element.textContent = String(text); return element; };
  const list = value => Array.isArray(value) ? value : [];
  const state = { nodes: [], edges: [], sources: [], selected: null, loadedFor: null, loading: false, loaded: false, buttons: new Map(), paths: [] };
  const stage = item => item.source_id || ["source", "json", "workbook"].includes(item.kind) ? "source" : ["output", "view", "workspace", "report", "managed"].includes(item.kind) ? "output" : "upstream";
  const count = value => value !== null && value !== undefined && Number.isFinite(Number(value)) ? Number(value).toLocaleString() : null;
  function explorerLink(source, text = "Explore source data ↗") { const link = node("a", "button button-quiet", text); link.href = window.SamCollector?.target ? window.SamCollector.explorerUrl(source) : `/service/sources?${new URLSearchParams({ source })}`; link.target = "_blank"; link.rel = "noopener noreferrer"; return link; }
  function safeLink(url) { if (typeof url !== "string") return null; if (/^\/(?!\/)/.test(url)) return url; try { const parsed = new URL(url); return parsed.protocol === "https:" && ["entra.microsoft.com", "learn.microsoft.com", "graph.microsoft.com", "datasite.atlassian.net", "security.microsoft.com", "intune.microsoft.com", "admin.exchange.microsoft.com"].includes(parsed.hostname) ? url : null; } catch (_) { return null; } }
  function sourceFor(item) { return state.sources.find(source => source.id === item.source_id); }
  function nodeCount(item) { const amount = count(item.count); if (amount !== null) return `${amount} ${item.unit || "records"}`; const source = sourceFor(item); const collections = list(source?.collections); return collections.length ? `${collections.length} collections` : item.status || (stage(item) === "source" ? "Awaiting ingestion" : item.subtitle || ""); }
  function selectedPaths() {
    if (!state.selected) return new Set(state.nodes.map(item => item.id));
    const related = new Set([state.selected]);
    for (const direction of ["parents", "children"]) {
      const visited = new Set([state.selected]); const queue = [state.selected];
      while (queue.length) {
        const current = queue.shift();
        state.edges.forEach(edge => {
          const next = direction === "parents" && edge.to === current ? edge.from : direction === "children" && edge.from === current ? edge.to : null;
          if (next && !visited.has(next)) { visited.add(next); related.add(next); queue.push(next); }
        });
      }
    }
    return related;
  }
  function selection() {
    const related = selectedPaths();
    state.buttons.forEach((button, id) => { button.classList.toggle("selected", id === state.selected); button.classList.toggle("related", Boolean(state.selected) && related.has(id) && id !== state.selected); button.classList.toggle("faded", Boolean(state.selected) && !related.has(id)); button.setAttribute("aria-pressed", String(id === state.selected)); });
    state.paths.forEach(({ path, edge }) => { const active = Boolean(state.selected) && related.has(edge.from) && related.has(edge.to); path.classList.toggle("active", active); path.classList.toggle("faded", Boolean(state.selected) && !active); path.setAttribute("marker-end", active ? "url(#dependency-arrow-active)" : "url(#dependency-arrow)"); });
    const info = $("#dependency-selection-copy"); const actions = $("#dependency-selection-actions"); info.replaceChildren(); actions.replaceChildren();
    const selected = state.nodes.find(item => item.id === state.selected);
    if (!selected) { info.append(node("strong", "", "Follow a record from Entra to your workspace"), node("p", "", "Select a node to highlight its upstream sources and downstream uses.")); actions.append(explorerLink(state.sources[0]?.id || "", "Open source explorer ↗")); return; }
    info.append(node("strong", "", selected.label || selected.id));
    const incoming = state.edges.filter(edge => edge.to === selected.id).map(edge => `${state.nodes.find(item => item.id === edge.from)?.label || edge.from}${edge.label ? ` (${edge.label})` : ""}`);
    const outgoing = state.edges.filter(edge => edge.from === selected.id).map(edge => `${state.nodes.find(item => item.id === edge.to)?.label || edge.to}${edge.label ? ` (${edge.label})` : ""}`);
    if (incoming.length) info.append(node("p", "", `From: ${incoming.join(" · ")}`));
    if (outgoing.length) info.append(node("p", "", `Used by: ${outgoing.join(" · ")}`));
    if (selected.source_id) actions.append(explorerLink(selected.source_id));
    else { const url = safeLink(selected.url); if (url) { const link = node("a", "button button-quiet", stage(selected) === "output" ? "Open workspace →" : "Open source ↗"); link.href = url; if (url.startsWith("https:")) { link.target = "_blank"; link.rel = "noopener noreferrer"; } actions.append(link); } }
    const clear = node("button", "text-button", "Show all paths"); clear.type = "button"; clear.addEventListener("click", () => { state.selected = null; selection(); }); actions.append(clear);
  }
  function select(id) { state.selected = state.selected === id ? null : id; selection(); }
  function renderList() {
    const groups = { upstream: "Entra and business inputs", source: "Collected sources", output: "Management workspaces" }; const target = $("#dependency-list-content"); target.replaceChildren();
    for (const [key, label] of Object.entries(groups)) {
      const group = node("div", "dependency-list-group"); group.append(node("h3", "", label)); const ul = node("ul");
      state.nodes.filter(item => stage(item) === key).forEach(item => {
        const li = node("li"); const button = node("button", "text-button", item.label || item.id); button.type = "button"; button.addEventListener("click", () => { select(item.id); $("#dependency-selection").scrollIntoView({ block: "nearest", behavior: "auto" }); }); li.append(button);
        const detail = nodeCount(item); if (detail) li.append(node("small", "", detail));
        const targets = state.edges.filter(edge => edge.from === item.id).map(edge => state.nodes.find(target => target.id === edge.to)?.label || edge.to); if (targets.length) li.append(node("small", "", `Feeds: ${targets.join(" · ")}`));
        if (item.source_id) { const link = explorerLink(item.source_id, "Explore ↗"); link.className = ""; li.append(link); }
        ul.append(li);
      });
      group.append(ul); target.append(group);
    }
    if (window.matchMedia("(max-width: 700px)").matches) $("#dependency-list").open = true;
  }
  function renderGraph() {
    const canvas = $("#dependency-canvas"); if (!canvas || !state.nodes.length) return;
    const width = canvas.clientWidth; if (!width) return;
    const groups = ["upstream", "source", "output"].map(kind => state.nodes.filter(item => stage(item) === kind));
    const maxRows = Math.max(...groups.map(group => group.length), 1); const height = Math.max(310, maxRows * 62 + 16); const nodeWidth = Math.min(248, (width - 140) / 3); const nodeHeight = 52;
    const xs = [0, (width - nodeWidth) / 2, width - nodeWidth]; const positions = new Map(); canvas.style.height = `${height}px`; canvas.replaceChildren(); state.buttons.clear(); state.paths = [];
    const ns = "http://www.w3.org/2000/svg"; const svg = document.createElementNS(ns, "svg"); svg.setAttribute("class", "dependency-edges"); svg.setAttribute("viewBox", `0 0 ${width} ${height}`); svg.setAttribute("aria-hidden", "true");
    const defs = document.createElementNS(ns, "defs");
    for (const [id, color] of [["dependency-arrow", "var(--border)"], ["dependency-arrow-active", "var(--blue)"]]) { const marker = document.createElementNS(ns, "marker"); marker.setAttribute("id", id); marker.setAttribute("markerWidth", "7"); marker.setAttribute("markerHeight", "7"); marker.setAttribute("refX", "6"); marker.setAttribute("refY", "3.5"); marker.setAttribute("orient", "auto"); const arrow = document.createElementNS(ns, "path"); arrow.setAttribute("d", "M0,0 L7,3.5 L0,7 Z"); arrow.setAttribute("fill", color); arrow.setAttribute("stroke", "none"); marker.append(arrow); defs.append(marker); }
    svg.append(defs); canvas.append(svg);
    groups.forEach((items, column) => items.forEach((item, index) => {
      const step = height / Math.max(items.length, 1); const y = step * index + (step - nodeHeight) / 2; positions.set(item.id, { x: xs[column], y, width: nodeWidth, height: nodeHeight, column });
    }));
    state.edges.forEach(edge => {
      const from = positions.get(edge.from); const to = positions.get(edge.to); if (!from || !to) return;
      const path = document.createElementNS(ns, "path"); path.setAttribute("class", "dependency-edge"); const x1 = from.x + from.width; const y1 = from.y + from.height / 2; const x2 = to.x; const y2 = to.y + to.height / 2; const bend = Math.max(28, (x2 - x1) / 2);
      if (from.column === to.column) { const side = from.x + from.width + 15; path.setAttribute("d", `M${x1},${y1} C${side},${y1} ${side},${y2} ${x2 + to.width},${y2}`); }
      else path.setAttribute("d", `M${x1},${y1} C${x1 + bend},${y1} ${x2 - bend},${y2} ${x2 - 3},${y2}`);
      path.setAttribute("marker-end", "url(#dependency-arrow)"); const title = document.createElementNS(ns, "title"); title.textContent = edge.label || "Data dependency"; path.append(title); svg.append(path); state.paths.push({ path, edge });
    });
    state.nodes.forEach(item => { const position = positions.get(item.id); if (!position) return; const button = node("button", `dependency-node ${stage(item)}`); button.type = "button"; button.style.left = `${position.x}px`; button.style.top = `${position.y}px`; button.style.width = `${position.width}px`; button.style.height = `${position.height}px`; button.dataset.node = item.id; button.setAttribute("aria-label", `${item.label || item.id}${nodeCount(item) ? `, ${nodeCount(item)}` : ""}. Highlight dependencies`); button.append(node("span", "dependency-node-name", item.label || item.id)); if (nodeCount(item)) button.append(node("span", "dependency-node-count", nodeCount(item))); button.addEventListener("click", () => select(item.id)); canvas.append(button); state.buttons.set(item.id, button); });
    selection();
  }
  function accept(data, key) {
    state.sources = list(data.sources); state.nodes = list(data.dependencies?.nodes); state.edges = list(data.dependencies?.edges); state.loaded = true; state.loadedFor = key;
      $("#dependency-empty").hidden = Boolean(state.nodes.length); $("#dependency-visual").hidden = !state.nodes.length; $("#dependency-list").hidden = !state.nodes.length; $("#dependency-selection").hidden = !state.nodes.length;
      if (!state.nodes.length) $("#dependency-empty").textContent = "No source dependencies are indexed yet. Ingest connected sources to build the map.";
      if (!state.nodes.some(item => item.id === state.selected)) state.selected = null;
      renderList(); selection(); renderGraph();
  }
  function updateTenant(data) {
    const catalog=window.SamCollector.sourceCatalog(data), key=JSON.stringify(catalog);
    $("#dependency-load-indicator").hidden=true;
    $("#dependency-error").hidden=true;
    if(state.loadedFor===key)return;
    accept(catalog,key);
  }
  async function refresh(admin, force = false) {
    if(window.SamCollector?.target) {
      if(state.loading)return;
      state.loading=true;$("#dependency-load-indicator").hidden=false;
      try {
        const response=await fetch(window.SamCollector.deltaBase,{credentials:'same-origin',headers:{Accept:'application/json'}});
        if(!response.ok)throw Error(`Source map unavailable (${response.status}).`);
        window.SamCollector.update(await response.json());
      } catch(error) {$("#dependency-error").textContent=error.message;$("#dependency-error").hidden=false;}
      finally {state.loading=false;$("#dependency-load-indicator").hidden=true;}
      return;
    }
    const key = `${admin?.stats?.last_ingestion || ""}/${admin?.stats?.last_portfolio_import || ""}/${admin?.it_import?.last_import || ""}`;
    if (state.loading || !force && state.loaded && state.loadedFor === key) return;
    state.loading = true; $("#dependency-load-indicator").hidden = false; $("#dependency-error").hidden = true;
    try {
      const response = await fetch("/service/api/sources", { credentials: "same-origin", headers: { Accept: "application/json" } }); if (!response.ok) throw new Error(`Source map unavailable (${response.status}).`); const data = await response.json(); accept(data, key);
    } catch (failure) { $("#dependency-error").textContent = failure.message; $("#dependency-error").hidden = false; }
    finally { state.loading = false; $("#dependency-load-indicator").hidden = true; }
  }
  window.SourceDependencies = { refresh, updateTenant };
  if(window.SamCollector?.target && window.SamCollector.latest)updateTenant(window.SamCollector.latest);
  let resizeTimer; new ResizeObserver(() => { clearTimeout(resizeTimer); resizeTimer = setTimeout(renderGraph, 100); }).observe($("#dependency-canvas"));
  $("#dependency-refresh").addEventListener("click", () => refresh(null, true));
  window.matchMedia("(max-width: 700px)").addEventListener("change", event => { if (event.matches) $("#dependency-list").open = true; else renderGraph(); });
})();
