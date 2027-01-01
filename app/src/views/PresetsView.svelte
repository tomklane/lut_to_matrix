<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/api";
  import { app, fmt } from "../lib/state.svelte";
  import { baseName, confirmAsk, dirName, joinPath, openFiles, saveFile } from "../lib/platform";
  import Icon from "../lib/ui/Icon.svelte";
  import RefitPanel from "./RefitPanel.svelte";

  onMount(() => app.refreshPresets());

  const list = $derived(app.presets?.presets ?? []);
  // Remembered by the app, so switching tabs or restarting keeps the ticks.
  const excluded = $derived(app.presetsExcluded);
  const chosen = $derived(list.filter((p) => !excluded.has(p.name)));
  const allIncluded = $derived(chosen.length === list.length);

  function toggle(name: string) {
    const s = new Set(excluded);
    if (s.has(name)) s.delete(name);
    else s.add(name);
    app.presetsExcluded = s;
  }

  // Select mode: pick several presets (click, shift-click for a range, or filter and
  // Select All) and delete them in one go.
  let selecting = $state(false);
  let selected = $state<Set<string>>(new Set());
  let filter = $state("");
  let anchor = $state<number | null>(null);
  const shown = $derived(
    selecting && filter.trim()
      ? list.filter((p) => (p.name + " " + p.source_lut).toLowerCase().includes(filter.trim().toLowerCase()))
      : list,
  );

  function startSelecting() {
    selecting = true;
    selected = new Set();
    filter = "";
    anchor = null;
    renaming = null;
  }

  function stopSelecting() {
    selecting = false;
    selected = new Set();
    filter = "";
  }

  function pick(i: number, e: MouseEvent | KeyboardEvent) {
    const s = new Set(selected);
    const name = shown[i].name;
    if (e.shiftKey && anchor !== null && anchor < shown.length) {
      // Range from the last clicked row takes that row's state.
      const on = s.has(shown[anchor].name);
      const [a, b] = anchor < i ? [anchor, i] : [i, anchor];
      for (let k = a; k <= b; k++) {
        if (on) s.add(shown[k].name);
        else s.delete(shown[k].name);
      }
    } else {
      if (s.has(name)) s.delete(name);
      else s.add(name);
      anchor = i;
    }
    selected = s;
  }

  function selectAll(on: boolean) {
    const s = new Set(selected);
    for (const p of shown) {
      if (on) s.add(p.name);
      else s.delete(p.name);
    }
    selected = s;
  }

  // A Resolve menu stores a position, not a name.
  const MENU_NOTE = "Presets after it move up in the next DCTL's menus. In grades that use one of them, check the Look Preset after replacing the DCTL.";

  async function removeSelected() {
    const names = list.map((p) => p.name).filter((n) => selected.has(n));
    if (!names.length) return;
    const head = names.slice(0, 3).map((n) => `“${n}”`).join(", ");
    const more = names.length > 3 ? ` and ${names.length - 3} more` : "";
    const what = names.length === 1 ? head : `${names.length} presets (${head}${more})`;
    if (!(await confirmAsk(`Remove ${what} from your preset library? This can't be undone.\n\n${MENU_NOTE}`, "Remove presets", `Remove ${names.length}`))) return;
    const failed: string[] = [];
    for (const n of names) {
      try {
        await api.presetRemove(n);
      } catch (e) {
        failed.push(`${n}: ${e}`);
      }
    }
    await app.refreshPresets();
    const gone = names.length - failed.length;
    const ex = new Set(excluded);
    for (const n of names) ex.delete(n);
    app.presetsExcluded = ex;
    selected = new Set(failed.map((f) => f.slice(0, f.indexOf(":"))));
    if (gone) app.notify(`Removed ${gone} preset${gone === 1 ? "" : "s"}`);
    if (failed.length) app.notify(`Couldn't remove: ${failed.join("; ")}`, "error");
    if (!failed.length) stopSelecting();
  }

  // Refit: a page of its own on this tab, for all presets or the selected ones.
  let refitOnly = $state<string[] | null>(null);
  function openRefit(only: string[] | null) {
    refitOnly = only;
    if (only && !app.refit.progress && !Object.keys(app.refit.results).length) {
      app.refit.ticked = new Set();
      app.refit.rows = [];
    }
    stopSelecting();
    app.refit.open = true;
  }

  const hiddenSelected = $derived([...selected].filter((n) => !shown.some((p) => p.name === n)).length);
  const allShownSelected = $derived(shown.length > 0 && shown.every((p) => selected.has(p.name)));

  let renaming = $state<string | null>(null);
  let newName = $state("");

  function focus(el: HTMLInputElement) {
    el.focus();
    el.select();
  }
  async function endRename(name: string, keep: boolean) {
    // Closing the field blurs it, which comes back here.
    if (renaming !== name) return;
    const target = newName.trim();
    renaming = null;
    if (!keep || !target || target === name) return;
    try {
      await api.presetRename(name, target);
      if (excluded.has(name)) app.presetsExcluded = new Set([...[...excluded].filter((n) => n !== name), target]);
      await app.refreshPresets();
    } catch (e) {
      app.notify(String(e), "error");
    }
  }

  async function remove(name: string) {
    if (!(await confirmAsk(`Remove “${name}” from your preset library? This can't be undone.\n\n${MENU_NOTE}`, "Remove preset", "Remove"))) return;
    try {
      await api.presetRemove(name);
      await app.refreshPresets();
    } catch (e) {
      app.notify(String(e), "error");
    }
  }

  async function exportOne(name: string) {
    const safe = name.replace(/[^A-Za-z0-9 _-]/g, "").replace(/\s+/g, "_");
    const path = await saveFile(joinPath(app.lastDir, `${safe}.json`), [{ name: "LUT Matrix preset", extensions: ["json"] }]);
    if (!path) return;
    try {
      await api.presetExport(name, path);
      app.notify(`Exported ${baseName(path)}`);
    } catch (e) {
      app.notify(String(e), "error");
    }
  }

  async function importFiles() {
    const paths = await openFiles([{ name: "Preset or fit", extensions: ["json"] }]);
    if (!paths.length) return;
    await app.importPresets(paths);
  }

  async function build() {
    if (!chosen.length) return;
    const path = await saveFile(joinPath(app.lastDir, "OpenDRT_v1.1.0.1_LUTmatch.dctl"), [{ name: "DCTL", extensions: ["dctl"] }]);
    if (!path) return;
    try {
      await api.opendrtBuild(
        chosen.map((p) => p.name),
        path,
      );
      app.lastDir = dirName(path);
      app.notify(`Wrote ${baseName(path)} with ${chosen.length} preset${chosen.length === 1 ? "" : "s"}`);
    } catch (e) {
      app.notify(String(e), "error");
    }
  }
</script>

<div class="page">
  {#if app.refit.open}
    <RefitPanel only={refitOnly} onclose={() => (app.refit.open = false)} />
  {:else}
  <div class="top">
    <p class="muted">
      Your OpenDRT presets, fitted to LUTs or colour charts and stored only on this computer. Build writes an OpenDRT DCTL with the
      ticked presets in its Look Preset menu, in this order, and their tonescales in its Tonescale Preset menu, where they change
      brightness and leave your presets' colour alone. It also adds a P3-D65 2.6 power display option (“DCI - 2.6 Power / P3-D65”).
    </p>
    <div class="actions">
      {#if list.length}<button class="btn" onclick={startSelecting} disabled={selecting}>Select…</button>{/if}
      {#if list.some((p) => p.refittable)}
        <button class="btn" onclick={() => openRefit(null)} disabled={selecting} title="Fit presets again with this version, from their LUTs">
          {#if app.refit.progress}<span class="spinner"></span>{:else}<Icon name="refresh" size={14} />{/if} Refit…
        </button>
      {/if}
      <button class="btn" onclick={importFiles}><Icon name="plus" size={14} /> Import…</button>
      <button class="btn primary" onclick={build} disabled={!chosen.length || selecting}><Icon name="export" size={14} /> Build OpenDRT DCTL…</button>
    </div>
  </div>

  {#if selecting && list.length}
    <div class="selectbar card">
      <input type="checkbox" checked={allShownSelected} onchange={() => selectAll(!allShownSelected)} aria-label="Select all shown" />
      <input class="filter" type="search" placeholder="Filter by name or LUT" bind:value={filter} aria-label="Filter presets" />
      <span class="muted num">{selected.size} selected{hiddenSelected ? ` (${hiddenSelected} hidden by the filter)` : ""}</span>
      <button class="btn plain" onclick={() => selectAll(true)} disabled={allShownSelected}>Select {filter.trim() ? "shown" : "all"}</button>
      <button class="btn plain" onclick={() => (selected = new Set())} disabled={!selected.size}>Select none</button>
      <span class="spacer"></span>
      <button class="btn" onclick={() => openRefit([...selected])} disabled={!selected.size || !!app.refit.progress}>Refit {selected.size || ""}…</button>
      <button class="btn danger" onclick={removeSelected} disabled={!selected.size}><Icon name="trash" size={14} /> Remove {selected.size || ""}…</button>
      <button class="btn" onclick={stopSelecting}>Done</button>
    </div>
    <p class="faint small hint">Click presets to select them; shift-click selects a range.</p>
  {/if}

  {#if !list.length}
    <div class="empty card">
      <Icon name="library" size={32} />
      <h2>No presets yet</h2>
      <p class="muted">Match OpenDRT to a LUT, then save the result here.</p>
      <button class="btn" onclick={() => (app.view = "opendrt")}>Go to OpenDRT Match</button>
    </div>
  {:else}
    {#if !selecting && list.length > 1}
      <label class="all muted">
        <input type="checkbox" checked={allIncluded} indeterminate={!allIncluded && chosen.length > 0} onchange={() => (app.presetsExcluded = allIncluded ? new Set(list.map((p) => p.name)) : new Set())} />
        {chosen.length} of {list.length} go in the DCTL
      </label>
    {/if}
    <div class="group">
      {#each shown as p, i (p.name)}
        <!-- svelte-ignore a11y_no_static_element_interactions, a11y_no_noninteractive_tabindex -->
        <div
          class="row prow"
          class:picked={selecting && selected.has(p.name)}
          class:pickable={selecting}
          onclick={(e) => selecting && pick(i, e)}
          onkeydown={(e) => selecting && (e.key === " " || e.key === "Enter") && (e.preventDefault(), pick(i, e))}
          role={selecting ? "checkbox" : undefined}
          aria-checked={selecting ? selected.has(p.name) : undefined}
          tabindex={selecting ? 0 : undefined}
        >
          {#if selecting}
            <input type="checkbox" checked={selected.has(p.name)} tabindex="-1" aria-hidden="true" onclick={(e) => e.preventDefault()} />
            <div class="idx"></div>
          {:else}
            <input type="checkbox" checked={!excluded.has(p.name)} onchange={() => toggle(p.name)} aria-label="Include {p.name}" />
            <div class="idx faint num">{excluded.has(p.name) ? "–" : chosen.indexOf(p) + 9}</div>
          {/if}
          <div class="main">
            {#if renaming === p.name}
              <input
                type="text"
                bind:value={newName}
                use:focus
                onkeydown={(e) => {
                  if (e.key === "Enter") endRename(p.name, true);
                  if (e.key === "Escape") endRename(p.name, false);
                }}
                onblur={() => endRename(p.name, true)}
                aria-label="Preset name"
              />
            {:else}
              <div class="name">{p.name}</div>
            {/if}
            <div class="sub" title={p.source_lut}>{p.source_lut || "—"} · saved {p.created}</div>
          </div>
          <div class="nums num">
            {#if p.error}
              <div><span class="faint">{p.stock_error != null ? fmt(p.stock_error) + " →" : ""}</span> <b>{fmt(p.error[1])}</b> <span class="faint">{p.error[0]}</span></div>
            {/if}
            <div class="sub" title={p.noise ? `Brightness noise against the LUT's: 95% of colours below ×${fmt(p.noise[0], 2)}, noisiest ×${fmt(p.noise[1], 2)}` : ""}>
              {p.noise ? `noise ×${fmt(p.noise[0], 2)} · ` : ""}grey {fmt(p.grey_nits)} nits
            </div>
          </div>
          {#if p.notes.length}<span class="flag" title={p.notes.join("\n")}><Icon name="info" /></span>{/if}
          <div class="rowactions" class:hidden={selecting}>
            <button class="btn plain" title="Rename" onclick={() => ((renaming = p.name), (newName = p.name))}><Icon name="pencil" size={15} /></button>
            <button class="btn plain" title="Export to a file" onclick={() => exportOne(p.name)}><Icon name="export" size={15} /></button>
            <button class="btn plain danger" title="Remove" onclick={() => remove(p.name)}><Icon name="trash" size={15} /></button>
          </div>
        </div>
      {/each}
      {#if selecting && !shown.length}<div class="row"><span class="muted">No presets match “{filter}”.</span></div>{/if}
    </div>
    <p class="faint small">Numbers on the left are the presets' Look Preset menu positions in the built DCTL (OpenDRT's own looks are 0–8); in the Tonescale Preset menu they come after OpenDRT's 13 tonescales, in the same order.</p>
  {/if}

  {#if app.presets?.problems.length}
    <div class="card problems">
      {#each app.presets.problems as pr}<div class="sub"><Icon name="warn" size={13} /> {pr}</div>{/each}
    </div>
  {/if}

  {#if app.presets}
    <p class="faint small">Library folder: <span class="selectable mono">{app.presets.dir}</span></p>
  {/if}
  {/if}
</div>

<style>
  .page {
    max-width: 900px;
    padding: 20px 24px 40px;
  }
  .top {
    display: flex;
    flex-direction: column;
    gap: 14px;
    margin-bottom: 18px;
  }
  .top p {
    margin: 0;
    max-width: 700px;
  }
  .all {
    display: flex;
    align-items: center;
    gap: 12px;
    margin: 0 0 8px 14px;
    width: fit-content;
  }
  .actions .spinner {
    width: 13px;
    height: 13px;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    flex: none;
  }
  .prow {
    min-height: 56px;
  }
  .idx {
    width: 18px;
    text-align: right;
    font-size: 11px;
  }
  .main {
    flex: 1;
    min-width: 0;
  }
  .name {
    font-weight: 500;
  }
  .main .sub,
  .main .name {
    overflow-wrap: anywhere;
  }
  .nums {
    text-align: right;
    font-size: 12px;
  }
  .flag {
    color: var(--amber);
    display: flex;
  }
  .rowactions {
    display: flex;
    gap: 0;
  }
  .rowactions.hidden {
    visibility: hidden;
  }
  .pickable {
    cursor: default;
    user-select: none;
  }
  .picked {
    background: color-mix(in srgb, var(--accent) 12%, transparent);
  }
  .selectbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
    padding: 8px 12px;
    margin-bottom: 6px;
    position: sticky;
    top: 0;
    z-index: 2;
  }
  .selectbar .filter {
    flex: 1 1 140px;
    max-width: 220px;
  }
  .spacer {
    flex: 1;
  }
  .hint {
    margin: 0 0 10px 12px;
  }
  .rowactions .btn {
    color: var(--label-2);
  }
  .rowactions .btn.danger:hover {
    color: var(--red);
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
    padding: 48px;
    color: var(--label-3);
    text-align: center;
  }
  .empty h2 {
    color: var(--label);
    font-size: 16px;
  }
  .empty p {
    margin: 0 0 6px;
  }
  .small {
    font-size: 11.5px;
    margin: 10px 0 0 12px;
  }
  .problems {
    margin-top: 14px;
    color: var(--amber);
  }
  input[type="checkbox"] {
    accent-color: var(--accent);
    width: 15px;
    height: 15px;
    margin: 0;
  }
</style>
