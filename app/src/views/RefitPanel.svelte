<script lang="ts">
  // Refit (DECISIONS D74): fit saved presets again from the LUTs they were made from, compare the
  // old and new matches, and only then replace the old ones or save the new ones beside them.
  import { onMount } from "svelte";
  import { api, type RefitResult, type RefitRow } from "../lib/api";
  import { duration, matchSummary, secondsPerMatch } from "../lib/match";
  import { baseName, confirmAsk, LUT_FILTER, openFiles, openFolders } from "../lib/platform";
  import { app, fmt } from "../lib/state.svelte";
  import Icon from "../lib/ui/Icon.svelte";
  import FitSettings from "./FitSettings.svelte";

  let { only = null, onclose }: { /** Tick just these at first. */ only?: string[] | null; onclose: () => void } = $props();

  const r = $derived(app.refit);
  const running = $derived(!!r.progress);
  const plural = (n: number, w: string) => `${n} ${w}${n === 1 ? "" : "s"}`;

  /* ---------- finding the LUTs ---------- */

  onMount(() => {
    if (!running) find();
  });

  /** Look again for the LUTs not found yet; what was found stays. */
  async function find(names?: string[], files: string[] = []) {
    if (r.finding || running) return;
    r.finding = true;
    try {
      await app.refreshPresets();
      const all = (app.presets?.presets ?? []).map((p) => p.name);
      const known = new Map(r.rows.map((x) => [x.name, x]));
      const ask = names ?? all.filter((n) => known.get(n)?.status !== "ready");
      const got = ask.length ? await api.refitFind(ask, $state.snapshot(app.lutFolders), files) : [];
      const ticked = new Set([...r.ticked].filter((n) => all.includes(n)));
      for (const row of got) {
        const before = known.get(row.name);
        // A file picked by hand that is another LUT: still the user's choice, but not ticked.
        if (row.status === "ready" && before?.status !== "ready" && (names || !only || only.includes(row.name))) ticked.add(row.name);
        known.set(row.name, row);
      }
      r.rows = all.map((n) => known.get(n)).filter((x): x is RefitRow => !!x);
      r.ticked = ticked;
      if (names && got[0]?.status === "missing") app.notify("That LUT couldn't be used for this preset", "error");
    } catch (e) {
      app.notify(String(e), "error");
    } finally {
      r.finding = false;
    }
  }

  async function addFolders() {
    const p = await openFolders(app.lutFolders[app.lutFolders.length - 1] ?? app.lastDir);
    if (!p.length) return;
    app.lutFolders = [...new Set([...app.lutFolders, ...p])];
    await find();
  }
  async function locate(row: RefitRow) {
    const p = await openFiles([LUT_FILTER]);
    if (p.length) await find([row.name], p);
  }

  const usable = (x: RefitRow) => x.status === "ready" || x.status === "different";
  const nFound = $derived(r.rows.filter((x) => x.status === "ready").length);
  const nMissing = $derived(r.rows.filter((x) => x.status === "missing").length);
  const hasResults = $derived(Object.keys(r.results).length > 0);
  const allTicked = $derived(r.rows.some(usable) && r.rows.filter(usable).every((x) => r.ticked.has(x.name)));

  function toggle(name: string) {
    const s = new Set(r.ticked);
    if (s.has(name)) s.delete(name);
    else s.add(name);
    r.ticked = s;
  }
  function toggleAll() {
    r.ticked = allTicked ? new Set() : new Set(r.rows.filter(usable).map((x) => x.name));
  }

  /** Earlier presets of the same LUTs: their new fits are the same. */
  const twins = $derived.by(() => {
    const first = new Map<string, string>();
    const out: Record<string, string> = {};
    for (const x of r.rows) {
      if (!x.key || !usable(x)) continue;
      const f = first.get(x.key);
      if (f) out[x.name] = f;
      else first.set(x.key, x.name);
    }
    return out;
  });

  /* ---------- running ---------- */

  const chosen = $derived(r.rows.filter((x) => usable(x) && r.ticked.has(x.name)));
  const fits = $derived(new Set(chosen.map((x) => x.key ?? x.name)).size);
  /** Results neither saved nor discarded. */
  const unsaved = $derived(Object.values(r.results).filter((x) => x.after && !r.saved[x.name]));

  let now = $state(Date.now());
  $effect(() => {
    if (!running) return;
    now = Date.now();
    const t = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(t);
  });
  const progressLine = $derived.by(() => {
    const p = r.progress;
    if (!p) return "";
    const s = (now - p.started) / 1000;
    const left = p.done ? ` · about ${duration((s / p.done) * (p.total - p.done))} left` : "";
    return `${r.stopping ? "Stopping after the one being fitted… " : ""}${p.done} of ${p.total}${r.stopping ? "" : left}`;
  });
  let order: string[] = $state([]);
  const current = $derived(r.progress ? order[r.progress.done] : undefined);

  const better = (x: RefitResult) => !!x.before && !!x.after && x.after.mean < x.before.mean - 0.005;
  const worse = (x: RefitResult) => !!x.before && !!x.after && x.after.mean > x.before.mean + 0.05;
  /** Worth keeping: not worse, or it fixes what the old one failed. */
  const keep = (x: RefitResult) => !!x.after && x.after.safe && (!worse(x) || !x.before?.safe);

  async function discardOk(what: string) {
    return (
      !unsaved.length ||
      (await confirmAsk(`${unsaved.length === 1 ? "1 new fit isn't" : `${unsaved.length} new fits aren't`} saved yet.`, "Discard the new fits?", what))
    );
  }

  async function run() {
    if (!chosen.length || running || !(await discardOk("Discard and refit"))) return;
    order = chosen.map((x) => x.name);
    const names = order.slice();
    r.results = {};
    r.saved = {};
    r.stopping = false;
    r.progress = { done: 0, total: names.length, started: Date.now(), current: "" };
    try {
      const out = await api.refitRun(names, $state.snapshot(app.match));
      r.results = Object.fromEntries(out.map((x) => [x.name, x]));
      r.ticked = new Set(out.filter(keep).map((x) => x.name));
      const ok = out.filter((x) => x.after).length;
      app.notify(r.stopping && out.length < names.length ? `Stopped: ${ok} refitted, ${names.length - out.length} not done` : `Refitted ${plural(ok, "preset")}. Nothing is replaced yet`);
    } catch (e) {
      app.notify(String(e), "error");
    } finally {
      r.progress = null;
      r.stopping = false;
    }
  }
  async function stop() {
    r.stopping = true;
    await api.refitCancel();
  }

  /* ---------- saving ---------- */

  const toSave = $derived(unsaved.filter((x) => r.ticked.has(x.name)));

  async function save(how: "replace" | "copy") {
    const names = toSave.map((x) => x.name);
    if (!names.length) return;
    const bad = toSave.filter((x) => !x.after!.safe).length;
    if (
      how === "replace" &&
      !(await confirmAsk(
        `${names.length === 1 ? `“${names[0]}” gets its new fit` : `${names.length} presets get their new fits`}. They keep their names and their places in the DCTL's menus; the old ones are kept in a backup folder beside your library.${bad ? `\n\n${plural(bad, "new fit")} did not pass every safety check.` : ""}`,
        "Replace presets",
        `Replace ${names.length}`,
      ))
    )
      return;
    try {
      const s = await api.refitSave(names, how);
      r.saved = { ...r.saved, ...Object.fromEntries(s.saved) };
      r.ticked = new Set([...r.ticked].filter((n) => !r.saved[n]));
      if (s.problems.length) app.notify(s.problems.join("\n"), "error");
      else
        app.notify(
          how === "replace" ? `Replaced ${plural(s.saved.length, "preset")}. Build the DCTL again to use ${s.saved.length === 1 ? "it" : "them"} in Resolve` : `Saved ${plural(s.saved.length, "new preset")}`,
        );
    } catch (e) {
      app.notify(String(e), "error");
    }
    await app.refreshPresets();
  }
  async function discard() {
    if (!(await discardOk("Discard"))) return;
    r.results = {};
    r.saved = {};
    r.ticked = new Set(r.rows.filter((x) => x.status === "ready").map((x) => x.name));
  }
</script>

<div class="head">
  <button class="btn" onclick={onclose}><Icon name="chevron" size={11} /> Presets</button>
  <h2>Refit presets</h2>
</div>
<p class="muted intro">
  Fits presets again with this version of the app, from the LUTs they were made from, and shows the old and new matches side by side.
  Nothing is replaced until you choose to.
</p>

<div class="group-title">LUT folders</div>
<div class="group">
  {#each app.lutFolders as f (f)}
    <div class="row">
      <div class="label mono">{f}</div>
      <button class="btn plain" title="Stop looking here" aria-label="Remove {f}" onclick={() => (app.lutFolders = app.lutFolders.filter((x) => x !== f))} disabled={running}><Icon name="x" size={13} /></button>
    </div>
  {/each}
  <div class="row">
    <div class="label sub">
      {#if r.finding}
        <span class="spinner"></span> Looking for the LUTs…
      {:else if nMissing}
        {plural(nMissing, "preset's LUT").replace("preset's LUTs", "presets' LUTs")} not found yet. Add the folders your LUTs are in; folders inside them are searched too.
      {:else}
        Presets saved from now on remember where their LUTs are. Folders are searched when a LUT has moved.
      {/if}
    </div>
    {#if app.lutFolders.length}<button class="btn plain" onclick={() => find()} disabled={running || r.finding}>Look again</button>{/if}
    <button class="btn" class:primary={nFound === 0 && nMissing > 0} onclick={addFolders} disabled={running || r.finding}><Icon name="plus" size={13} /> Add LUT folder…</button>
  </div>
</div>

<div class="group-title second">Presets <span class="faint">{r.ticked.size} of {r.rows.length} ticked</span></div>
<div class="group">
  <div class="row thead">
    <input type="checkbox" checked={allTicked} onchange={toggleAll} aria-label="Tick all" disabled={running || !r.rows.some(usable)} />
    <div class="main sub">Preset and its LUT</div>
    <div class="cmp sub">Old match → new</div>
  </div>
  {#each r.rows as x (x.name)}
    {@const res = r.results[x.name]}
    <div class="row prow" class:off={x.status === "never"}>
      <input type="checkbox" checked={r.ticked.has(x.name)} onchange={() => toggle(x.name)} aria-label="Refit {x.name}" disabled={running || !usable(x)} />
      <div class="main">
        <div class="name">{x.name}{#if r.saved[x.name]}<span class="tag"><Icon name="check" size={11} /> {r.saved[x.name] === x.name ? "replaced" : `saved as ${r.saved[x.name]}`}</span>{/if}</div>
        <div class="sub" title={x.paths.join("\n")}>
          {#if x.status === "ready"}{x.files.join(" + ")}
          {:else if x.status === "different"}<span class="bad"><Icon name="warn" size={11} /> {x.files.join(" + ")} is not the LUT this was fitted to: its grays differ. Tick it to fit to it anyway</span>
          {:else if x.status === "missing"}<span class="bad"><Icon name="warn" size={11} /> LUT not found</span>
          {:else}{x.why}{/if}
        </div>
        {#if twins[x.name]}<div class="sub">Same LUT as {twins[x.name]}, so its new fit is the same</div>{/if}
        {#if res?.error}<div class="sub bad">{res.error}</div>{/if}
      </div>
      <div class="cmp num">
        {#if res?.before && res.after}
          <div>
            <span class="faint">{fmt(res.before.mean)} →</span> <b class:good={better(res)} class:bad={worse(res)}>{fmt(res.after.mean)}</b>
            <span class="faint">{res.metric}</span>
            {#if res.notes.length}<span class="note" title={res.notes.join("\n")}><Icon name="info" size={13} /></span>{/if}
          </div>
          <div class="sub">95% below {fmt(res.before.p95)} → {fmt(res.after.p95)}</div>
          {#if res.before.folds || res.after.folds}<div class="sub" class:bad={res.after.folds > 0}>folds {res.before.folds} → {res.after.folds}</div>{/if}
          {#if !res.after.safe}<div class="sub bad"><Icon name="warn" size={11} /> new fit fails a safety check</div>
          {:else if !res.before.safe}<div class="sub good">fixes a safety check the old one fails</div>{/if}
        {:else if current === x.name}
          <span class="spinner"></span>
        {:else if running && order.indexOf(x.name) > r.progress!.done}
          <span class="sub">waiting</span>
        {:else if !running && (x.status === "missing" || x.status === "different")}
          <button class="btn" onclick={() => locate(x)} disabled={r.finding}>Locate…</button>
        {/if}
      </div>
    </div>
  {:else}
    <div class="row sub">{r.finding ? "Looking…" : "No presets"}</div>
  {/each}
</div>

<div class="group-title second">{unsaved.length && !running ? "New fits" : "Run"}</div>
<div class="group">
  {#if unsaved.length && !running}
    <div class="row">
      <div class="label sub">
        {#if toSave.length}Replacing keeps names and menu positions, and backs the old presets up. Or save the new fits beside them, to compare in Resolve.
        {:else}Tick the new fits to keep.{/if}
      </div>
      <div class="value">
        <button class="btn plain" onclick={discard}>Discard</button>
        <button class="btn" onclick={() => save("copy")} disabled={!toSave.length}>Save as new</button>
        <button class="btn primary" onclick={() => save("replace")} disabled={!toSave.length}>Replace {toSave.length || ""}…</button>
      </div>
    </div>
  {/if}
  <div class="row">
    <div class="label">Fit settings<div class="sub">{matchSummary(app.match)}</div></div>
    <div class="value">
      <button class="btn" onclick={() => (r.showSettings = !r.showSettings)} aria-expanded={r.showSettings}>{r.showSettings ? "Hide" : "Change…"}</button>
    </div>
  </div>
  {#if r.showSettings}<div class="settings fade-in"><FitSettings disabled={running} /></div>{/if}
  <div class="row go">
    {#if r.progress}
      <div class="progress">
        <div class="track"><div class="fill" style="width:{(100 * r.progress.done) / r.progress.total}%"></div></div>
        <div class="sub num">{progressLine}</div>
      </div>
      <button class="btn" onclick={stop} disabled={r.stopping}><Icon name="stop" size={13} /> {r.stopping ? "Stopping…" : "Stop"}</button>
    {:else}
      <span class="muted grow">
        {#if app.batchProgress}A batch is running
        {:else if !chosen.length}Tick the presets to refit
        {:else}{plural(chosen.length, "preset")}{fits < chosen.length ? ` from ${plural(fits, "LUT")}` : ""} · about {duration(fits * secondsPerMatch(app.match))}{/if}
      </span>
      <button class="btn large" class:primary={!unsaved.length} onclick={run} disabled={!chosen.length || r.finding || !!app.batchProgress}><Icon name="play" size={14} /> Refit {chosen.length || ""}{hasResults ? " again" : ""}</button>
    {/if}
  </div>
</div>

<style>
  .head {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .head h2 {
    font-size: 17px;
    margin: 0;
  }
  .head .btn :global(svg) {
    transform: rotate(180deg);
  }
  .intro {
    margin: 10px 0 18px 2px;
    max-width: 640px;
  }
  .second {
    margin-top: 20px;
  }
  .mono {
    font-family: ui-monospace, "SF Mono", Menlo, Consolas, monospace;
    font-size: 12px;
    overflow-wrap: anywhere;
  }
  .note {
    color: var(--label-3);
    vertical-align: -2px;
  }
  .thead {
    min-height: 30px;
  }
  .prow {
    align-items: flex-start;
  }
  .prow > input {
    margin-top: 2px;
  }
  .off {
    opacity: 0.6;
  }
  .main {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .name {
    font-weight: 500;
  }
  .cmp {
    flex: none;
    min-width: 150px;
    text-align: right;
    font-size: 12.5px;
  }
  .tag {
    margin-left: 8px;
    font-weight: 400;
    font-size: 11.5px;
    color: var(--green);
  }
  .good {
    color: var(--green);
  }
  .bad {
    color: var(--red);
  }
  .row .sub.good {
    color: var(--green);
  }
  .row .sub.bad {
    color: var(--red);
  }
  .settings {
    background: color-mix(in srgb, var(--label) 3%, transparent);
    border-top: 1px solid var(--separator);
    border-bottom: 1px solid var(--separator);
  }
  .go {
    min-height: 54px;
  }
  .grow {
    flex: 1;
  }
  .progress {
    flex: 1;
  }
  .track {
    height: 5px;
    border-radius: 3px;
    background: var(--surface-2);
    overflow: hidden;
  }
  .fill {
    height: 100%;
    background: var(--accent);
    transition: width 0.3s;
  }
  .progress .sub {
    margin-top: 4px;
  }
  .cmp .spinner {
    display: inline-block;
  }
  .label .spinner {
    display: inline-block;
    vertical-align: -2px;
    margin-right: 4px;
  }
  input[type="checkbox"] {
    accent-color: var(--accent);
    width: 15px;
    height: 15px;
    margin: 0;
    flex: none;
  }
</style>
