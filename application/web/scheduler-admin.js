(() => {
  'use strict';
  const $ = id => document.getElementById(id);
  if (!$('scheduler-panel')) return;
  let saved, draft = false, previewed = null, busy = false, sequence = 0;
  const error = message => { $('scheduler-error').textContent = message; $('scheduler-error').hidden = !message; };
  async function request(path = '', options = {}) {
    const response = await fetch('/api/scheduler' + path, {credentials:'same-origin', ...options, headers:{'content-type':'application/json','x-requested-with':'software-asset-manager'}});
    const value = await response.json();
    if (!response.ok) throw new Error(value.error || 'Scheduler request failed.');
    return value;
  }
  function invalidate() { sequence++; previewed = null; $('scheduler-save').disabled = true; $('scheduler-preview-result').textContent = ''; }
  function changed() { draft = true; invalidate(); }
  function configuration() { return JSON.parse($('scheduler-json').value); }
  function payload() { return {version:saved.version, reason:$('scheduler-reason').value, configuration:configuration()}; }
  function cell(row, text, tag = 'td') { const node = document.createElement(tag); node.textContent = text; row.append(node); return node; }
  function renderHealth(value) {
    const health = value.health;
    if (!health) return;
    const lines = [];
    if (value.effective_enabled && health.heartbeat_stale) lines.push('Attention: scheduler heartbeat is more than two minutes old or missing.');
    for (const run of health.runs || []) {
      lines.push(`${run.status}  |  ${run.source_id || 'Collection'}  |  ${run.stage}  |  ${run.processed}/${run.total}  |  recovery ${run.recovery_attempts}/3${run.recovery_attempts >= 3 && run.status === 'Failed' ? ' (exhausted)' : ''}  |  ${run.message || ''}`);
    }
    for (const slot of value.status?.slots || []) {
      if (['Skipped','Waiting','Failed'].includes(slot.status || slot.state)) lines.push(`${slot.scenario}: ${slot.status || slot.state}  |  ${slot.message || 'Review collection details'}`);
    }
    for (const source of health.checkpoints || []) {
      if (source.stale) lines.push(`Stale: ${source.source_id}  |  last success ${source.last_success || 'Never'}  |  freshness ${source.freshness_hours} hours`);
    }
    const attention = (value.effective_enabled && health.heartbeat_stale) || (health.runs || []).some(r => r.status === 'Failed') || (health.checkpoints || []).some(s => s.stale) || (value.status?.slots || []).some(s => ['Skipped','Failed'].includes(s.status || s.state));
    $('scheduler-health').setAttribute('role',attention ? 'alert' : 'status');
    $('scheduler-health').textContent = (lines.length ? lines.join('\n') : 'No collection health warnings in the current sample.') + '\n' + health.note;
  }
  function render() {
    const config = saved.configuration;
    $('scheduler-status').textContent = `Version ${saved.version} · ${saved.effective_enabled ? 'Scheduling enabled' : 'Scheduling paused'}${saved.deployment_enabled === null ? ' · Waiting for updated collector' : saved.deployment_enabled ? '' : ' · Disabled by deployment setting'} · Last checked: ${saved.checked_at || 'Not yet checked'}`;
    $('scheduler-enabled').checked = config.enabled;
    const table = document.createElement('table'), head = document.createElement('tr');
    ['Enabled','Job','Command','Daily schedule','Latest occurrence'].forEach(text => cell(head,text,'th')); table.append(head);
    for (const job of config.jobs) {
      const row = document.createElement('tr'), toggle = document.createElement('input');
      toggle.type = 'checkbox'; toggle.checked = job.enabled; toggle.setAttribute('aria-label', `Enable ${job.label}`);
      toggle.addEventListener('change', () => { try { const value = configuration(), target = value.jobs.find(j => j.id === job.id); if (!target) throw new Error('Job was removed from the JSON draft.'); target.enabled = toggle.checked; $('scheduler-json').value = JSON.stringify(value,null,2); changed(); error(''); } catch (e) { error(e.message); toggle.checked = job.enabled; } });
      cell(row,'').append(toggle); cell(row,job.label); cell(row,job.command.name);
      const s = job.schedule; cell(row,`${s.at} + ${s.delay_minutes} min · ${s.timezone} · catch up until ${s.catch_up_until}`);
      const slot = (saved.status.slots || []).find(s => s.scenario === job.id);
      cell(row,slot ? `${slot.day} · ${slot.status || slot.state}${slot.message ? ' · '+slot.message : ''}` : 'No occurrence'); table.append(row);
    }
    $('scheduler-jobs').replaceChildren(table);
    $('scheduler-history').textContent = (saved.history || []).map(h => `Version ${h.version} · ${h.actor} · ${h.reason}`).join('\n') || 'No configuration changes yet.';
  }
  async function refresh(reload = false) {
    if (busy) return;
    busy = true;
    try {
      const value = await request();
      renderHealth(value);
      if (draft && !reload) {
        $('scheduler-status').textContent = `Unsaved draft based on version ${saved.version}. Saved version: ${value.version}. Reload saved JSON to discard the draft.`;
        return;
      }
      saved = value; draft = false; invalidate(); $('scheduler-json').value = JSON.stringify(saved.configuration,null,2); render(); error('');
    } catch (e) { error(e.message); }
    finally { busy = false; }
  }
  $('scheduler-json').addEventListener('input', changed);
  $('scheduler-reason').addEventListener('input', changed);
  $('scheduler-enabled').addEventListener('change', () => { try { const value = configuration(); value.enabled = $('scheduler-enabled').checked; $('scheduler-json').value = JSON.stringify(value,null,2); changed(); error(''); } catch (e) { error(e.message); } });
  $('scheduler-reload').addEventListener('click', () => refresh(true));
  $('scheduler-preview').addEventListener('click', async () => {
    if (!saved || busy) return;
    invalidate(); const token = sequence; busy = true; $('scheduler-preview').disabled = true;
    try { const proposed = payload(), result = await request('/preview',{method:'POST',body:JSON.stringify(proposed)}); if (token !== sequence) return; previewed = proposed; $('scheduler-preview-result').textContent = JSON.stringify(result.preview,null,2); $('scheduler-save').disabled = false; error(''); }
    catch (e) { error(e.message); }
    finally { busy = false; $('scheduler-preview').disabled = false; }
  });
  $('scheduler-save').addEventListener('click', async () => {
    if (!previewed || busy) return;
    const proposed = previewed, token = sequence; busy = true; $('scheduler-save').disabled = true;
    try {
      const result = await request('',{method:'PUT',body:JSON.stringify(proposed)});
      if (sequence === token) { draft = false; $('scheduler-reason').value = ''; }
      else { saved.version = result.version; }
      invalidate(); error('');
    } catch (e) { invalidate(); error(e.message); return; }
    finally { busy = false; }
    await refresh();
  });
  window.SamScheduler = {refresh};
  if (window.setInterval) window.setInterval(() => { if (!document.hidden && !$('scheduler-panel').hidden) refresh(); }, 30000);
})();
