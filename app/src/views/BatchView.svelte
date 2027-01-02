<script lang="ts">
  import { api, type BatchItem, type CineonGamut, type FeedKind, type PairSummary, type Stage, type StockNames } from "../lib/api";
  import { app, cameraName, fmt, gamutLabel, transferLabel } from "../lib/state.svelte";
  import { confirmAsk, LUT_FILTER, openFile, openFiles, saveFile } from "../lib/platform";
  import { duration, matchSummary, secondsPerMatch } from "../lib/match";
  import Icon from "../lib/ui/Icon.svelte";
  import SpacePicker from "../lib/ui/SpacePicker.svelte";
  import Toggle from "../lib/ui/Toggle.svelte";
  import FitSettings from "./FitSettings.svelte";

  const b = $derived(app.batch);
  const negatives = $derived(b?.items.filter((i) => i.stage === "negative") ?? []);
  const prints = $derived(b?.items.filter((i) => i.stage === "print") ?? []);
  const fulls = $derived(b?.items.filter((i) => i.stage === "full") ?? []);
  const nNeg = $derived(negatives.filter((i) => i.include).length);
  const nPrint = $derived(prints.filter((i) => i.include).length);
  const nFull = $derived(fulls.filter((i) => i.include).length);
  const pairs = $derived(nNeg * nPrint);
  /** No negative ticked: each print is matched on its own. */
  const alone = $derived(nNeg === 0 ? nPrint : 0);
  /** Pairs or prints on their own, plus full LUTs: what a run matches. */
  const jobs = $derived(pairs + alone + nFull);
  const plural = (n: number, w: string) => `${n} ${w}${n === 1 ? "" : "s"}`;
  const kinds = $derived([pairs && plural(pairs, "pair"), alone && plural(alone, "print"), nFull && plural(nFull, "full LUT")].filter((k) => k) as string[]);
  const goLabel = $derived(kinds.length > 1 ? `Match all ${jobs}` : `Match ${kinds[0] ?? ""}`);

  const feedWords: Record<FeedKind, string> = { cineon: "Cineon", adx10: "ADX10", film_log: "FilmLog" };
  const feedOf = (i: BatchItem): FeedKind => app.batchPrintFeed ?? i.feed ?? "cineon";
  const tickedPrints = $derived(prints.filter((i) => i.include));
  /** Ticked prints per film log, e.g. "2 FilmLog, 1 Cineon". */
  const feedCounts = $derived(
    (["film_log", "cineon", "adx10"] as FeedKind[])
      .map((k) => [tickedPrints.filter((i) => feedOf(i) === k).length, feedWords[k]] as const)
      .filter(([n]) => n)
      .map(([n, w]) => `${n} ${w}`)
      .join(", "),
  );
  const guessed = $derived(app.batchPrintFeed === null ? tickedPrints.filter((i) => i.feed === null).length : 0);
  const stageWords: Record<Stage, string> = { negative: "negative", print: "print", full: "full LUT" };
  const running = $derived(!!app.batchProgress);

  /* ---------- the lists ---------- */

  async function update(u: Parameters<typeof api.batchUpdate>[0]) {
    try {
      app.batch = await api.batchUpdate(u);
    } catch (e) {
      app.notify(String(e), "error");
    }
  }
  async function add(stage: Stage) {
    const paths = await openFiles([LUT_FILTER]);
    if (paths.length) await app.addToBatch(paths, stage);
  }
  async function remove(ids: number[]) {
    try {
      app.batch = await api.batchRemove(ids);
    } catch (e) {
      app.notify(String(e), "error");
    }
  }
  async function removeAll(list: BatchItem[], title: string) {
    if (await confirmAsk(`Take all ${list.length} LUTs off the ${title} list? The files aren't touched.`, "Remove all", "Remove all")) await remove(list.map((i) => i.id));
  }

  /** The LUT whose spaces are being edited. */
  let spacesOf = $state<number | null>(null);

  let editing = $state<number | null>(null);
  let editText = $state("");
  function startEdit(i: BatchItem) {
    editing = i.id;
    editText = i.name;
  }
  async function finishEdit(i: BatchItem, keep: boolean) {
    if (editing !== i.id) return;
    editing = null;
    if (keep && editText.trim() !== i.name) await update([{ id: i.id, name: editText }]);
  }
  function focus(el: HTMLInputElement) {
    el.focus();
    el.select();
  }

  // Quick ticks for prints by variant ("Native", "D60" …) and the neutralized flag.
  const variantWords = $derived([...new Set(prints.map((p) => p.variant_word).filter((w): w is string => !!w))]);
  const hasFlags = $derived(prints.some((p) => p.flags.length > 0));
  function tick(list: BatchItem[], test: (p: BatchItem) => boolean) {
    update(list.map((p) => ({ id: p.id, include: test(p) })));
  }

  function spaceLabel(i: BatchItem) {
    const out = `${gamutLabel(i.output.gamut, app.catalog)} · ${transferLabel(i.output)}`;
    if (i.stage === "negative") return cameraName(i.input, app.catalog);
    if (i.stage === "full") return `${cameraName(i.input, app.catalog)} → ${out}`;
    if (nNeg === 0) return `${feedWords[feedOf(i)]} → ${out}`;
    return out;
  }

  /* ---------- stock names ---------- */

  let showNames = $state(false);
  type Row = [string, string];
  type TableKey = "looks" | "variants" | "flags" | "negatives";
  let names = $state<Record<TableKey, Row[]>>({ looks: [], variants: [], flags: [], negatives: [] });
  const tables: { key: TableKey; title: string; sub: string; ph: Row }[] = [
    { key: "looks", title: "Looks", sub: "Look code at the start of a print's file name → stock name", ph: ["Look4", "2383v1"] },
    { key: "variants", title: "Variants", sub: "Code after the look's dash → word", ph: ["N", "D60"] },
    { key: "flags", title: "Flags", sub: "Code after the variant → word", ph: ["gn", "Neutralized"] },
    { key: "negatives", title: "Negatives", sub: "Start of a negative's file name → name (when the stock number isn't in it)", ph: ["MyNeg", "5219custom"] },
  ];
  function toRows(s: StockNames) {
    return {
      looks: Object.entries(s.looks) as Row[],
      variants: Object.entries(s.variants) as Row[],
      flags: Object.entries(s.flags) as Row[],
      negatives: Object.entries(s.negatives ?? {}) as Row[],
    };
  }
  async function openNames() {
    showNames = !showNames;
    if (showNames) names = toRows(await api.stockNamesGet());
  }
  async function saveNames() {
    const obj = (rows: Row[]) => Object.fromEntries(rows.filter(([k, v]) => k.trim() && v.trim()).map(([k, v]) => [k.trim(), v.trim()]));
    try {
      app.batch = await api.stockNamesSet({
        looks: obj(names.looks),
        variants: obj(names.variants),
        flags: obj(names.flags),
        negatives: obj(names.negatives),
      });
      app.notify("Stock names saved; LUT names updated");
    } catch (e) {
      app.notify(String(e), "error");
    }
  }
  async function importNames() {
    const p = await openFile([{ name: "Stock names", extensions: ["json"] }]);
    if (!p) return;
    try {
      names = toRows(await api.stockNamesImport(p));
      await saveNames();
    } catch (e) {
      app.notify(String(e), "error");
    }
  }

  /* ---------- running ---------- */

  let now = $state(Date.now());
  $effect(() => {
    if (!running) return;
    const t = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(t);
  });
  const remaining = $derived.by(() => {
    const p = app.batchProgress;
    if (!p || p.done === 0) return null;
    return ((now - p.started) / 1000 / p.done) * (p.total - p.done);
  });

  async function run(checkOnly: boolean) {
    if (running) return;
    const unsaved = (b?.results ?? []).filter((r) => r.fitted !== null && !app.batchSaved.has(r.name)).length;
    if (
      unsaved &&
      !(await confirmAsk(
        `${unsaved === 1 ? "1 fitted result isn't" : `${unsaved} fitted results aren't`} saved to your library. Starting again clears ${unsaved === 1 ? "it" : "them"} from the list.`,
        "Clear the results?",
        checkOnly ? "Check anyway" : "Match anyway",
      ))
    )
      return;
    app.batchStopping = false;
    app.batchSaved = new Set();
    app.batchProgress = { done: 0, total: jobs, started: Date.now(), last: "" };
    if (app.batch) app.batch.results = [];
    app.batchSelected = new Set();
    const total = jobs;
    try {
      app.batch = await api.batchRun({
        settings: $state.snapshot(app.match),
        check_only: checkOnly,
        fit_mismatched: app.batchFitMismatched,
        print_feed: app.batchPrintFeed,
        cineon_gamut: app.batchCineonGamut,
      });
      const done = app.batch.results;
      const fitted = done.filter((r) => r.fitted !== null).length;
      if (!checkOnly) {
        const skipped = done.filter((r) => r.error?.startsWith("skipped")).length;
        const failed = done.filter((r) => r.error).length - skipped;
        const line = [
          `${app.batchStopping && done.length < total ? "Batch stopped" : "Batch finished"}: ${fitted} fitted`,
          skipped && `${skipped} skipped`,
          failed && `${failed} failed`,
          done.length < total && `${total - done.length} not done`,
        ]
          .filter(Boolean)
          .join(", ");
        // Nothing fitted: say why, rather than leave it to a tooltip.
        const why = !fitted && done.find((r) => r.error)?.error;
        app.notify(why ? `${line}.\n${why.replace(/^skipped: /, "")}` : line, why ? "error" : "ok");
      }
    } catch (e) {
      app.notify(String(e), "error");
      app.batch = await api.batchState();
    } finally {
      app.batchProgress = null;
      app.batchStopping = false;
    }
  }
  async function stop() {
    app.batchStopping = true;
    await api.batchCancel();
  }

  /* ---------- results ---------- */

  /** Two decimals for a dark LUT's gray. */
  const nits = (v: number) => fmt(v, v < 1 ? 2 : 1);

  type Key = "name" | "fitted" | "gray" | "noise" | "stock" | "grey_nits";
  let sortKey = $state<Key>("fitted");
  let sortUp = $state(true);
  function sortBy(k: Key) {
    if (sortKey === k) sortUp = !sortUp;
    else {
      sortKey = k;
      sortUp = true;
    }
  }
  const results = $derived.by(() => {
    const r = [...(b?.results ?? [])];
    const v = (x: PairSummary) => (sortKey === "name" ? 0 : sortKey === "noise" ? (x.noise?.brightness_p95 ?? Infinity) : (x[sortKey] ?? Infinity));
    r.sort((a, c) => {
      const d = sortKey === "name" ? a.name.localeCompare(c.name) : v(a) - v(c);
      return sortUp ? d : -d;
    });
    return r;
  });
  const fittedCount = $derived(results.filter((r) => r.fitted !== null).length);
  const scale = $derived(Math.max(1, ...results.map((r) => r.stock ?? r.fitted ?? 0)));
  const checkOnlyResults = $derived(results.length > 0 && fittedCount === 0 && results.every((r) => !r.error));

  let open = $state<string | null>(null);
  function toggle(name: string) {
    const s = new Set(app.batchSelected);
    if (s.has(name)) s.delete(name);
    else s.add(name);
    app.batchSelected = s;
  }
  function selectAll(on: boolean) {
    app.batchSelected = on ? new Set(results.filter((r) => r.fitted !== null).map((r) => r.name)) : new Set();
  }

  async function saveSelected() {
    const list = [...app.batchSelected];
    if (!list.length) return;
    try {
      const existing = await api.batchExisting(list);
      let replace = false;
      if (existing.length) {
        replace = await confirmAsk(
          `${existing.length} of these are already in your library (${existing.slice(0, 3).join(", ")}${existing.length > 3 ? "…" : ""}). Replace them?`,
          "Replace presets",
          "Replace",
        );
        if (!replace) return;
      }
      const saved = await api.batchSave(list, replace);
      app.batchSaved = new Set([...app.batchSaved, ...list]);
      app.batchSelected = new Set();
      app.notify(`Saved ${plural(saved.length, "preset")} to your library`);
      app.refreshPresets();
    } catch (e) {
      app.notify(String(e), "error");
    }
  }
  async function exportCsv() {
    const p = await saveFile("batch.csv", [{ name: "CSV", extensions: ["csv"] }]);
    if (!p) return;
    try {
      await api.batchExportCsv(p);
      app.notify("CSV written");
    } catch (e) {
      app.notify(String(e), "error");
    }
  }
</script>

<div class="page">
  <p class="intro muted">
    Add negative LUTs (camera log → film negative) and print LUTs (film negative → display). Every ticked negative is stacked
    with every ticked print, as two LUT nodes in Resolve, and OpenDRT is matched to each pair. Pairs are named
    <span class="mono">negative_print</span> from their film stocks. With no negative ticked, each print
    is matched on its own. Full LUTs (camera log → display) are always matched on their own.
    Each LUT is measured and sorted into its list; names that would repeat get a letter added.
  </p>

  <div class="cols">
    {#each [{ stage: "negative" as Stage, title: "Negatives", list: negatives, n: nNeg }, { stage: "print" as Stage, title: "Prints", list: prints, n: nPrint }, { stage: "full" as Stage, title: "Full LUTs", list: fulls, n: nFull }] as col (col.stage)}
      <div class="col">
        <div class="col-head">
          <div class="group-title">{col.title} <span class="faint">{col.n}/{col.list.length} ticked</span></div>
          <span class="grow"></span>
          {#if col.list.length > 1}<button class="btn plain" onclick={() => removeAll(col.list, col.title)} disabled={running}>Remove all…</button>{/if}
          <button class="btn" onclick={() => add(col.stage)} disabled={running}><Icon name="plus" size={13} /> Add…</button>
        </div>
        {#if col.list.length > 1}
          <div class="chips">
            <span class="faint">Tick:</span>
            <button class="chip" onclick={() => tick(col.list, () => true)} disabled={running}>All</button>
            <button class="chip" onclick={() => tick(col.list, () => false)} disabled={running}>None</button>
            {#if col.stage === "print"}
              {#each variantWords as w (w)}
                <button class="chip" onclick={() => tick(prints, (p) => p.variant_word === w)} disabled={running}>{w}</button>
              {/each}
              {#if hasFlags}
                <button class="chip" onclick={() => tick(prints, (p) => p.flags.length > 0)} disabled={running}>Neutralized</button>
                <button class="chip" onclick={() => tick(prints, (p) => p.flags.length === 0)} disabled={running}>Not neutralized</button>
              {/if}
            {/if}
          </div>
        {/if}
        <div class="group list">
          {#each col.list as i (i.id)}
            <div class="row item" class:off={!i.include}>
              <input type="checkbox" checked={i.include} onchange={(e) => update([{ id: i.id, include: e.currentTarget.checked }])} aria-label="Include {i.name}" disabled={running} />
              <div class="label">
                {#if editing === i.id}
                  <input
                    class="name-edit"
                    type="text"
                    bind:value={editText}
                    use:focus
                    onkeydown={(e) => {
                      if (e.key === "Enter") finishEdit(i, true);
                      if (e.key === "Escape") finishEdit(i, false);
                    }}
                    onblur={() => finishEdit(i, true)}
                    aria-label="Name"
                  />
                {:else}
                  <button class="name" onclick={() => startEdit(i)} title="Rename (empty = automatic name)" disabled={running}>
                    {i.name}{#if i.name_edited}<span class="faint"> ✎</span>{/if}
                  </button>
                {/if}
                <div class="sub" title={i.path}>{i.file}</div>
                {#if spacesOf === i.id}
                  <div class="item-spaces">
                    <SpacePicker
                      input={i.input}
                      output={i.output}
                      show={i.stage === "negative" ? "input" : i.stage === "print" ? "output" : "both"}
                      disabled={running}
                      onchange={(c) => update([{ id: i.id, ...c }])}
                    />
                    <button class="btn plain" onclick={() => (spacesOf = null)}>Done</button>
                  </div>
                {:else}
                  <button class="sub spaces-btn" onclick={() => (spacesOf = i.id)} title="Change the spaces this LUT is read with" disabled={running}>{spaceLabel(i)}</button>
                {/if}
                <div class="sub measured" class:bad={i.measured.stage !== i.stage} title={i.measured.reason}>
                  {#if i.measured.stage !== i.stage}<Icon name="warn" size={11} />{/if}
                  <span class="ell"
                    >{i.measured.stage !== i.stage ? `Measures as a ${stageWords[i.measured.stage]}: ` : "Measured: "}{i.measured.reason}</span
                  >
                </div>
              </div>
              <div class="acts">
                <select
                  class="stage-pick"
                  value={i.stage}
                  onchange={(e) => update([{ id: i.id, stage: e.currentTarget.value as Stage }])}
                  title="Which list this LUT is in"
                  aria-label="Stage of {i.name}"
                  disabled={running}
                >
                  <option value="negative">Negative</option>
                  <option value="print">Print</option>
                  <option value="full">Full</option>
                </select>
                <button class="icon-btn" title="Remove" onclick={() => remove([i.id])} disabled={running}><Icon name="x" size={14} /></button>
              </div>
            </div>
          {:else}
            <div class="row empty faint">Drop LUTs anywhere in this window (each is measured and sorted), or use Add…</div>
          {/each}
        </div>
      </div>
    {/each}
  </div>

  <div class="group-title">Stock names</div>
  <div class="group">
    <div class="row">
      <div class="label">
        Print names from your stock-names table
        <div class="sub">
          e.g. Look4-N_gn_V2 → 2383v1_D60_Neutralized_V2 (a white move D55toD58 adds _D58). Negatives are named from the stock number and
          pull/push in their file names, or FilmLog; full LogC33_/LogC34_ LUTs become FilmLog_ + the print name.
        </div>
      </div>
      <div class="value"><button class="btn" onclick={openNames}>{showNames ? "Close" : "Edit…"}</button></div>
    </div>
    {#if showNames}
      <div class="names fade-in">
        {#each tables as t (t.key)}
          <div class="ntable">
            <div class="strong">{t.title}</div>
            <div class="sub faint">{t.sub}</div>
            {#each names[t.key] as row, k (k)}
              <div class="nrow">
                <input type="text" bind:value={row[0]} placeholder={t.ph[0]} aria-label="{t.title} code" />
                <span class="faint">→</span>
                <input type="text" bind:value={row[1]} placeholder={t.ph[1]} aria-label="{t.title} name" />
                <button class="icon-btn" title="Remove" onclick={() => (names[t.key] = names[t.key].filter((_, j) => j !== k))}><Icon name="x" size={13} /></button>
              </div>
            {/each}
            <button class="btn plain" onclick={() => (names[t.key] = [...names[t.key], ["", ""]])}><Icon name="plus" size={12} /> Add</button>
          </div>
        {/each}
        <div class="nfoot">
          <span class="faint small">{b?.names_path ?? ""}</span>
          <span class="grow"></span>
          <button class="btn" onclick={importNames}>Import…</button>
          <button class="btn primary" onclick={saveNames}>Save</button>
        </div>
      </div>
    {/if}
  </div>

  <div class="group-title">Run</div>
  <div class="group">
    <div class="row">
      <div class="label">Fit settings<div class="sub">{matchSummary(app.match)}</div></div>
      <div class="value">
        <button class="btn" onclick={() => (app.batchShowSettings = !app.batchShowSettings)} aria-expanded={app.batchShowSettings}>{app.batchShowSettings ? "Hide" : "Change…"}</button>
      </div>
    </div>
    {#if app.batchShowSettings}
      <div class="settings fade-in">
        <FitSettings disabled={running} />
        <p class="faint small">The same settings as on the OpenDRT Match tab and in Refit.</p>
      </div>
    {/if}
    {#if alone}
      <div class="row">
        <div class="label">
          Prints expect
          <div class="sub">
            {feedCounts}{guessed ? ` · ${guessed === 1 ? "1 LUT doesn't" : `${guessed} LUTs don't`} say, so Cineon is assumed` : ""}
          </div>
        </div>
        <div class="value">
          <select
            value={app.batchPrintFeed ?? "auto"}
            onchange={(e) => (app.batchPrintFeed = e.currentTarget.value === "auto" ? null : (e.currentTarget.value as FeedKind))}
            aria-label="Film log the prints expect"
            title="Automatic reads it from each LUT's text, its name and its folder's name. FilmLog is Deluxe's: ARRI LogC3 with 1.5× log saturation."
            disabled={running}
          >
            <option value="auto">Automatic</option>
            <option value="film_log">FilmLog (Deluxe)</option>
            <option value="cineon">Cineon Film Log</option>
            <option value="adx10">ACES ADX10</option>
          </select>
        </div>
      </div>
      {#if tickedPrints.some((i) => feedOf(i) === "cineon")}
        <div class="row">
          <div class="label">Cineon primaries<div class="sub">What the picture had before Cineon</div></div>
          <div class="value">
            <select
              value={app.batchCineonGamut}
              onchange={(e) => (app.batchCineonGamut = e.currentTarget.value as CineonGamut)}
              aria-label="Cineon primaries"
              disabled={running}
            >
              {#each app.catalog?.cineon_gamuts ?? [] as [id, name] (id)}<option value={id}>{name}</option>{/each}
            </select>
          </div>
        </div>
      {/if}
    {/if}
    <div class="row">
      <div class="label">Fit mismatched LUTs<div class="sub">Pairs or LUTs whose 18% gray comes out black or far too bright, or that clip between the stages, are skipped unless this is on. Dark ones (day for night) are fitted either way</div></div>
      <div class="value"><Toggle bind:checked={app.batchFitMismatched} label="Fit mismatched LUTs" disabled={running} /></div>
    </div>
    <div class="row go">
      {#if app.batchProgress}
        {@const p = app.batchProgress}
        <div class="progress">
          <div class="track"><div class="fill" style="width:{p.total ? (100 * p.done) / p.total : 0}%"></div></div>
          <div class="sub num">
            {app.batchStopping ? "Stopping after the LUT being matched… " : ""}{`${p.done} of ${p.total}`}{p.last ? ` · last: ${p.last}` : ""}{remaining !== null && !app.batchStopping ? ` · about ${duration(remaining)} left` : ""}
          </div>
        </div>
        <button class="btn" onclick={stop} disabled={app.batchStopping}><Icon name="stop" size={13} /> {app.batchStopping ? "Stopping…" : "Stop"}</button>
      {:else}
        <span class="muted"
          >{jobs ? `${kinds.join(" + ")} · about ${duration(jobs * secondsPerMatch(app.match))}` : nNeg ? "Tick at least one print or full LUT" : "Nothing ticked"}</span
        >
        <span class="grow"></span>
        {#if app.refit.progress}<span class="muted">Presets are being refitted</span>{/if}
        <button class="btn" onclick={() => run(true)} disabled={!jobs || !!app.refit.progress} title="Check the pairs fit together, without matching">Check</button>
        <button class="btn primary large" onclick={() => run(false)} disabled={!jobs || !!app.refit.progress}
          ><Icon name="play" size={14} /> {goLabel}</button
        >
      {/if}
    </div>
  </div>

  {#if results.length}
    <div class="res-head">
      <div class="group-title">
        Results — {results.length}{fittedCount ? `, ${fittedCount} fitted` : ""}
        {#if checkOnlyResults}<span class="faint">(check only)</span>{/if}
      </div>
      {#if fittedCount}
        <div class="res-tools">
          <button class="btn plain" onclick={() => selectAll(app.batchSelected.size === 0)}>{app.batchSelected.size ? "Select none" : "Select all fitted"}</button>
          <button class="btn" onclick={exportCsv}>Export CSV…</button>
          <button class="btn primary" onclick={saveSelected} disabled={!app.batchSelected.size}>Save {app.batchSelected.size || ""} to Library</button>
        </div>
      {/if}
    </div>
    <div class="table">
      <div class="tr th">
        <span></span>
        <button onclick={() => sortBy("name")}>Name{sortKey === "name" ? (sortUp ? " ↑" : " ↓") : ""}</button>
        <button onclick={() => sortBy("fitted")}>Fitted ΔE{sortKey === "fitted" ? (sortUp ? " ↑" : " ↓") : ""}</button>
        <button onclick={() => sortBy("gray")}>Gray axis{sortKey === "gray" ? (sortUp ? " ↑" : " ↓") : ""}</button>
        <button onclick={() => sortBy("noise")} title="Brightness noise against the LUT's: 95% of colours are below this. ×1 is as noisy as the LUT">Noise{sortKey === "noise" ? (sortUp ? " ↑" : " ↓") : ""}</button>
        <button onclick={() => sortBy("stock")}>Stock{sortKey === "stock" ? (sortUp ? " ↑" : " ↓") : ""}</button>
        <button onclick={() => sortBy("grey_nits")}>Grey{sortKey === "grey_nits" ? (sortUp ? " ↑" : " ↓") : ""}</button>
        <span>Checks</span>
      </div>
      {#each results as r (r.name)}
        <div class="tr" class:open={open === r.name}>
          <span>
            {#if r.fitted !== null}
              <input type="checkbox" checked={app.batchSelected.has(r.name)} onchange={() => toggle(r.name)} aria-label="Select {r.name}" />
            {/if}
          </span>
          <button class="pair" onclick={() => (open = open === r.name ? null : r.name)}>
            <Icon name="chevron" size={11} />
            <span class="mono">{r.name}</span>{#if r.full}<span class="tag">full</span>{:else if r.print_input}<span class="tag">print</span>{/if}{#if app.batchSaved.has(r.name)}<span class="tag saved">saved</span>{/if}
          </button>
          <span class="num">
            {#if r.fitted !== null}
              <span class="bar"><span class="bfill" style="width:{(100 * r.fitted) / scale}%"></span></span>
              <b>{fmt(r.fitted)}</b>
            {:else}<span class="faint">—</span>{/if}
          </span>
          <span class="num">{r.gray !== null ? fmt(r.gray) : "—"}</span>
          <span class="num" class:bad={(r.noise?.brightness_p95 ?? 0) > 1.3} title={r.noise ? `noisiest colour ×${fmt(r.noise.brightness_max, 2)}` : ""}
            >{r.noise ? `×${fmt(r.noise.brightness_p95, 2)}` : "—"}</span
          >
          <span class="num faint">{r.stock !== null ? fmt(r.stock) : "—"}</span>
          <span class="num">{r.grey_nits !== null ? nits(r.grey_nits) : `${nits(r.check.gray_nits)}*`}</span>
          <span class="checks">
            {#if r.error}
              <span class="bad" title={r.error}><Icon name="warn" size={13} /> {r.error.startsWith("skipped") ? "skipped" : "failed"}</span>
            {:else if !r.check.ok}
              <span class="bad" title={r.check.problems.join("\n")}><Icon name="warn" size={13} /> mismatch</span>
            {:else if r.safety_ok === false}
              <span class="bad"><Icon name="warn" size={13} /> safety</span>
            {:else if r.check.dark}
              <span class="dark" title={r.check.dark}><Icon name="info" size={13} /> dark</span>
            {:else}
              <span class="good"><Icon name="check" size={13} /> ok</span>
            {/if}
          </span>
        </div>
        {#if open === r.name}
          <div class="detail fade-in">
            {#if r.full}
              <div><span class="faint">Full LUT</span> {r.print}, matched on its own</div>
              <div><span class="faint">Check</span> 18% gray → {fmt(r.check.gray_nits, 2)} nits</div>
            {:else if r.print_input}
              <div><span class="faint">Print</span> {r.print}, matched on its own · <span class="faint">fed</span> {r.print_input}</div>
              <div><span class="faint">Check</span> 18% gray → {fmt(r.check.gray_nits, 2)} nits</div>
            {:else}
              <div><span class="faint">Negative</span> {r.negative} · <span class="faint">Print</span> {r.print}</div>
              <div>
                <span class="faint">Pair check</span> 18% gray → {fmt(r.check.gray_nits, 2)} nits; {fmt(r.check.outside_percent, 1)}% of displayable
                colours clipped between the stages
              </div>
            {/if}
            {#each r.check.problems as pr}<div class="bad">{pr}</div>{/each}
            {#if r.check.dark && !r.notes?.includes(r.check.dark)}<div>{r.check.dark}</div>{/if}
            {#if r.error}<div class="bad">{r.error}</div>{/if}
            {#if r.fitted !== null}
              <div>
                <span class="faint">Start</span> {r.start} · <span class="faint">best preset</span> {fmt(r.best_preset ?? NaN)} ·
                <span class="faint">p95</span> {fmt(r.p95 ?? NaN)} · <span class="faint">{r.metric}</span>
              </div>
              {#if r.noise}
                {@const w = r.noise.worst}
                <div>
                  <span class="faint">Brightness noise vs the LUT</span>
                  {#if r.noise.brightness_median != null}typical ×{fmt(r.noise.brightness_median, 2)} ·{/if} 95% of colours below ×{fmt(r.noise.brightness_p95, 2)} ·
                  noisiest ×{fmt(r.noise.brightness_max, 2)}{w ? ` (${w.colour}, ${w.stops >= 0 ? "+" : "−"}${Math.abs(w.stops)} stops)` : ""} ·
                  <span class="faint">colour noise</span> ×{fmt(r.noise.colour_p95, 2)}
                </div>
              {/if}
              {#each r.notes as n}<div class="faint">{n}</div>{/each}
            {/if}
          </div>
        {/if}
      {/each}
    </div>
    <p class="faint small">
      Lower is closer to the stacked LUTs. Noise is brightness noise against the LUTs': 95% of colours are below it, and ×1 is as noisy. Grey is the fitted Display Grey Luminance (* = where 18% gray lands, for unfitted pairs).
      {#if b?.folder}Reports are kept in {b.folder}.{/if}
    </p>
  {/if}
</div>

<style>
  .page {
    max-width: 1320px;
    padding: 20px 24px 40px;
  }
  .intro {
    margin: 0 0 18px 2px;
    max-width: 760px;
  }
  .mono {
    font-family: ui-monospace, "SF Mono", Menlo, Consolas, monospace;
    font-size: 12px;
  }
  .cols {
    display: grid;
    grid-template-columns: 1fr 1fr 1fr;
    gap: 18px;
    margin-bottom: 20px;
  }
  @media (max-width: 1480px) {
    .cols {
      grid-template-columns: 1fr 1fr;
    }
  }
  @media (max-width: 1060px) {
    .cols {
      grid-template-columns: 1fr;
    }
  }
  .col {
    min-width: 0;
  }
  .measured {
    display: flex;
    gap: 4px;
    align-items: baseline;
    min-width: 0;
  }
  .measured :global(svg),
  .pair :global(svg) {
    flex: none;
  }
  .ell {
    overflow-wrap: anywhere;
    min-width: 0;
  }
  .stage-pick {
    font-size: 12px;
    min-width: 92px;
  }
  .tag {
    margin-left: 6px;
    font-size: 10.5px;
    padding: 0 5px;
    border-radius: 4px;
    border: 1px solid var(--border, currentColor);
    opacity: 0.75;
  }
  .spaces-btn {
    all: unset;
    display: block;
    cursor: pointer;
    font-size: 11.5px;
    color: var(--label-2);
    border-bottom: 1px dotted var(--label-3);
    max-width: 100%;
    overflow-wrap: anywhere;
    width: fit-content;
  }
  .spaces-btn:hover:not(:disabled),
  .spaces-btn:focus-visible {
    color: var(--accent);
  }
  .spaces-btn:disabled {
    cursor: default;
    border-bottom-color: transparent;
  }
  .item-spaces {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    margin: 4px 0;
  }
  .settings {
    background: color-mix(in srgb, var(--label) 3%, transparent);
    border-top: 1px solid var(--separator);
    border-bottom: 1px solid var(--separator);
  }
  .settings .small {
    margin: 4px 14px 10px;
  }
  .tag.saved {
    color: var(--green);
    opacity: 1;
  }
  .col-head {
    gap: 8px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 6px;
  }
  .col-head .group-title {
    margin: 0;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    align-items: center;
    margin: 0 0 8px 2px;
    font-size: 11.5px;
  }
  .chip {
    border: 1px solid var(--separator);
    background: var(--surface-2);
    color: var(--label);
    border-radius: 999px;
    padding: 1px 9px;
    font-size: 11.5px;
    cursor: pointer;
  }
  .chip:hover {
    border-color: var(--accent);
  }
  .list {
    max-height: 420px;
    overflow: auto;
  }
  .item {
    gap: 10px;
  }
  .item.off .name,
  .item.off .sub {
    opacity: 0.45;
  }
  .item .label {
    flex: 1;
    min-width: 0;
  }
  .item .sub {
    overflow-wrap: anywhere;
  }
  .name {
    all: unset;
    cursor: text;
    font-weight: 500;
    overflow-wrap: anywhere;
    display: block;
    max-width: 100%;
  }
  .name-edit {
    width: 100%;
  }
  .acts {
    display: flex;
    gap: 2px;
    flex: none;
  }
  .icon-btn {
    all: unset;
    cursor: pointer;
    color: var(--label-3);
    padding: 3px;
    border-radius: 5px;
    display: inline-flex;
  }
  .icon-btn:hover:not(:disabled) {
    color: var(--label);
    background: var(--surface-2);
  }
  .icon-btn:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .empty {
    font-size: 12px;
  }
  .group {
    margin-bottom: 20px;
  }
  .names {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 340px), 1fr));
    gap: 16px;
    padding: 10px 12px 12px;
  }
  .ntable {
    display: flex;
    flex-direction: column;
    gap: 5px;
    min-width: 0;
  }
  .nrow {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto minmax(0, 1.3fr) auto;
    gap: 5px;
    align-items: center;
  }
  .nrow input {
    width: 100%;
    min-width: 0;
  }
  .nfoot {
    grid-column: 1 / -1;
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .grow {
    flex: 1;
  }
  .strong {
    font-weight: 500;
  }
  .small {
    font-size: 11.5px;
  }
  .row.go {
    min-height: 54px;
    gap: 10px;
  }
  .progress {
    flex: 1;
    min-width: 0;
  }
  .track,
  .bar {
    height: 8px;
    border-radius: 4px;
    background: var(--surface-2);
    overflow: hidden;
    display: block;
  }
  .fill,
  .bfill {
    height: 100%;
    display: block;
    background: var(--accent);
    border-radius: 4px;
    transition: width 0.4s var(--ease);
  }
  .bar {
    width: 70px;
    height: 6px;
    display: inline-block;
    vertical-align: middle;
    margin-right: 6px;
  }
  .res-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
  }
  .res-tools {
    display: flex;
    gap: 6px;
    margin-bottom: 6px;
  }
  .table {
    border-radius: 10px;
    background: var(--surface);
    border: 1px solid var(--separator);
    overflow: hidden;
    margin-bottom: 10px;
  }
  .tr {
    display: grid;
    grid-template-columns: 28px minmax(0, 2.6fr) 130px 80px 70px 70px 60px 100px;
    gap: 8px;
    align-items: center;
    padding: 6px 12px;
    border-top: 1px solid var(--separator);
    font-size: 12.5px;
  }
  .tr.th {
    border-top: none;
    font-size: 11px;
    color: var(--label-2, var(--label));
    background: var(--surface-2);
  }
  .tr.th button {
    all: unset;
    cursor: pointer;
    font-weight: 600;
  }
  /* Narrow window: the name gets a line of its own above the numbers. */
  @media (max-width: 1160px) {
    .tr {
      grid-template-columns: 28px 130px repeat(4, minmax(56px, 1fr)) 100px;
      row-gap: 3px;
    }
    .tr > :nth-child(2),
    .tr.th > button:nth-child(2) {
      grid-column: 2 / -1;
    }
    .tr > :nth-child(3),
    .tr.th > button:nth-child(3) {
      grid-column: 2;
    }
  }
  .pair {
    all: unset;
    cursor: pointer;
    display: flex;
    gap: 6px;
    align-items: center;
    min-width: 0;
  }
  .pair .mono {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .tr.open .pair :global(svg) {
    transform: rotate(90deg);
  }
  .detail {
    padding: 8px 12px 10px 48px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 3px;
    background: var(--surface-2);
  }
  .checks span {
    display: inline-flex;
    gap: 4px;
    align-items: center;
  }
  .dark {
    color: var(--label-2);
  }
  .good {
    color: var(--green);
  }
  .bad {
    color: var(--amber);
  }
</style>
