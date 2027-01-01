<script lang="ts">
  import { onDestroy } from "svelte";
  import { api, type GrayPoint, type WhiteReading } from "../lib/api";
  import { app, cameraName, fmt, gamutLabel, metricLabel, transferLabel } from "../lib/state.svelte";
  import { confirmAsk } from "../lib/platform";
  import Segmented from "../lib/ui/Segmented.svelte";
  import Toggle from "../lib/ui/Toggle.svelte";
  import Icon from "../lib/ui/Icon.svelte";
  import DropHere from "./DropHere.svelte";

  let { onopen }: { onopen: () => void } = $props();

  const m = $derived(app.odrt && app.odrtForLut === app.lut?.path ? app.odrt : null);
  const metric = $derived(m ? metricLabel(m.metric) : "ΔE");

  type Brl = "auto" | "free" | "frozen";
  function getBrl(): Brl {
    if (app.match.freeze.includes("brl")) return "frozen";
    return app.match.auto_freeze_brilliance ? "auto" : "free";
  }
  function setBrl(v: Brl) {
    app.match.freeze = v === "frozen" ? ["brl"] : [];
    app.match.auto_freeze_brilliance = v === "auto";
  }
  // Noise levels (D55): the first three hold typical noise back (they act through Hue
  // Shaping); the last three cap the worst colour's brightness noise against the LUT's.
  type NoiseLevel = "off" | "balanced" | "quieter" | "plus20" | "plus10" | "lut";
  const noiseLevels: { id: NoiseLevel; label: string; hint: string; shaping: number; cap: number | null; shapeOnly?: boolean }[] = [
    { id: "off", label: "Off", hint: "No noise check", shaping: 0, cap: null },
    { id: "balanced", label: "Balanced", hint: "Keeps Hue Shaping from adding noise; typical noise about the LUT's", shaping: 1, cap: null, shapeOnly: true },
    { id: "quieter", label: "Quieter", hint: "Pushes typical noise a little under the LUT's; a few colours can still be noisier", shaping: 2, cap: null, shapeOnly: true },
    { id: "plus20", label: "At most +20%", hint: "No colour gets more than 20% more brightness noise than the LUT gives it. Costs a little match, and time", shaping: 1, cap: 1.2 },
    { id: "plus10", label: "At most +10%", hint: "No colour gets more than 10% more brightness noise than the LUT. Costs some match, and time", shaping: 1, cap: 1.1 },
    { id: "lut", label: "No more than the LUT", hint: "No colour gets more brightness noise than the LUT gives it. Costs the most match, and time", shaping: 1, cap: 1.0 },
  ];
  function getNoise(): NoiseLevel {
    const cap = app.match.noise_cap ?? null;
    if (cap !== null) return cap <= 1.0 ? "lut" : cap <= 1.1 ? "plus10" : "plus20";
    const k = app.match.hue_shape_noise;
    return k <= 0 ? "off" : k >= 2 ? "quieter" : "balanced";
  }
  function setNoise(id: NoiseLevel) {
    const l = noiseLevels.find((x) => x.id === id)!;
    app.match.hue_shape_noise = l.shaping;
    app.match.noise_cap = l.cap;
  }

  type Effort = "quick" | "standard" | "thorough";
  const efforts: Record<Effort, [number, number]> = { quick: [40, 2], standard: [150, 3], thorough: [300, 4] };
  function getEffort(): Effort {
    return app.match.max_iterations <= 60 ? "quick" : app.match.max_iterations >= 250 ? "thorough" : "standard";
  }
  function setEffort(e: Effort) {
    [app.match.max_iterations, app.match.starts] = efforts[e];
  }

  let elapsed = $state(0);
  let timer: ReturnType<typeof setInterval> | undefined;
  onDestroy(() => clearInterval(timer));

  let presetName = $state("");

  async function run() {
    if (!app.lut || !app.input || !app.output || app.odrtRunning) return;
    const path = app.lut.path;
    app.odrtRunning = true;
    app.odrtError = null;
    elapsed = 0;
    const t0 = Date.now();
    timer = setInterval(() => (elapsed = (Date.now() - t0) / 1000), 200);
    try {
      const r = await api.opendrtFit({
        path,
        input: $state.snapshot(app.input),
        output: $state.snapshot(app.output),
        settings: $state.snapshot(app.match),
      });
      app.odrt = r;
      app.odrtForLut = path;
      presetName = await api.defaultPresetName(path);
    } catch (e) {
      app.odrtError = String(e);
    } finally {
      clearInterval(timer);
      app.odrtRunning = false;
    }
  }

  async function save() {
    const name = presetName.trim();
    if (!name) return;
    try {
      let replace = false;
      if (await api.presetExists(name)) {
        replace = await confirmAsk(`A preset called “${name}” is already in your library. Replace it?`, "Replace preset", "Replace");
        if (!replace) return;
      }
      const saved = await api.presetSave(name, replace);
      app.notify(`Saved “${saved}” to your preset library`);
      app.refreshPresets();
    } catch (e) {
      app.notify(String(e), "error");
    }
  }

  // Gray axis (D33): the LUT's cast from D65 per stop, as measured before correction.
  const VISIBLE_L = 10;
  const VISIBLE_DUV = 0.005;
  function castName(p: GrayPoint): string {
    if (p.duv < 0.0015) return "neutral";
    const h = ((Math.atan2(p.b, p.a) * 180) / Math.PI + 360) % 360;
    if (h >= 20 && h < 70) return "red-orange";
    if (h >= 70 && h < 105) return "yellow";
    if (h >= 105 && h < 150) return "yellow-green";
    if (h >= 150 && h < 200) return "green";
    if (h >= 200 && h < 250) return "cyan";
    if (h >= 250 && h < 300) return "blue";
    if (h >= 300 && h < 340) return "magenta";
    return "red-magenta";
  }
  // The cast's hue at a fixed lightness, chroma exaggerated so it reads at a glance.
  function castColour(p: GrayPoint): string {
    const c = Math.hypot(p.a, p.b);
    if (p.duv < 0.0015 || c < 1e-6) return "var(--label-3)";
    return `lab(62% ${(45 * p.a) / c} ${(45 * p.b) / c})`;
  }
  type GrayView = "lut" | "fitted";
  let grayView = $state<GrayView>("lut");
  const hasFitted = $derived((m?.gray_axis_fitted?.length ?? 0) > 0);
  const showFitted = $derived(hasFitted && grayView === "fitted");
  const gray = $derived((showFitted ? m?.gray_axis_fitted : m?.gray_axis) ?? []);
  const grayLut = $derived(m?.gray_axis ?? []);
  const grayVisible = $derived(gray.filter((p) => p.l >= VISIBLE_L));
  const grayWorst = $derived(grayVisible.length ? grayVisible.reduce((a, b) => (b.duv > a.duv ? b : a)) : null);
  // One scale for both views, so switching shows how close the fit's grays are.
  const grayScale = $derived(
    Math.max(0.015, ...[...grayLut, ...(m?.gray_axis_fitted ?? [])].filter((p) => p.l >= VISIBLE_L).map((p) => p.duv)),
  );
  const tintOn = $derived(!!m?.config.tone_tint);
  const shapeOn = $derived(!!m?.config.hue_shape);
  const shapeParts = $derived([
    ...(m?.config.hue_shape?.layers ? ["Film Layers"] : []),
    ...(m?.config.hue_shape?.spline ? ["TPS3D"] : []),
  ]);

  // The look under the stock tonescales (D69).
  const tones = $derived.by(() => {
    const t = m?.tonescales ?? [];
    return t.length ? { n: t.length, mean: t.reduce((a, x) => a + x[1], 0) / t.length, worst: t.reduce((a, x) => (x[1] > a[1] ? x : a)) } : null;
  });

  const whiteXy = (w: WhiteReading) => `x ${fmt(w.x, 4)}, y ${fmt(w.y, 4)}`;

  // Noise result: the fit's noise against the LUT's.
  type NoiseView = "brightness" | "colour";
  let noiseView = $state<NoiseView>("brightness");
  const noiseStops = $derived(
    (m?.noise?.by_stop ?? []).map((p) =>
      noiseView === "brightness"
        ? { stops: p.stops, mid: p.brightness_median, max: p.brightness_max }
        : { stops: p.stops, mid: p.colour_median, max: p.colour_max },
    ),
  );
  // One scale for both views, with room above ×1.
  const noiseScale = $derived(1.08 * Math.max(1.4, ...(m?.noise?.by_stop ?? []).flatMap((p) => [p.brightness_max, p.colour_max])));
  const noiseNums = $derived.by(() => {
    const n = m?.noise;
    if (!n) return null;
    return noiseView === "brightness"
      ? { mid: n.brightness_median, p95: n.brightness_p95, max: n.brightness_max }
      : { mid: n.colour_median, p95: n.colour_p95, max: n.colour_max };
  });
  const signed = (v: number) => `${v >= 0 ? "+" : "−"}${Math.abs(v)}`;

  const bars = $derived(
    m
      ? [
          { label: "Stock OpenDRT", sub: "Standard look, ACES-2.0 tonescale, 10 nits grey", s: m.stock },
          { label: "Best preset", sub: m.start.description, s: m.best_preset },
          {
            label: "Fitted",
            sub: `grey ${fmt(m.config.grey_nits)} nits${m.frozen.length ? ` · frozen: ${m.frozen.join(", ")}` : ""}${
              tintOn ? " · with Tone Tint" : ""
            }${shapeOn ? ` · with Hue Shaping${shapeParts.length ? ` (${shapeParts.join(", ")})` : ""}` : ""}`,
            s: m.fitted,
          },
        ]
      : [],
  );
  const scale = $derived(m ? Math.max(m.stock.mean, m.best_preset.mean, m.fitted.mean) * 1.05 : 1);
  const smoothOk = $derived(m ? m.safety.roughness <= 1.5 * m.safety.stock_roughness : true);
  const foldsOk = $derived(m ? (m.safety.folds ?? 0) <= (m.safety.stock_folds ?? 0) : true);
</script>

{#if !app.lut}
  <DropHere {onopen} text="Drop the LUT to match" />
{:else if app.input && app.output}
  <div class="page">
    <p class="intro muted">
      Fits every OpenDRT look parameter and the grey level so that OpenDRT — fed DaVinci Wide Gamut / Intermediate —
      reproduces this LUT. Save the result to your library and build an OpenDRT DCTL with it as a Look Preset.
    </p>

    <div class="group-title">Match</div>
    <div class="group">
      <div class="row">
        <div class="label">LUT</div>
        <div class="value"><span class="strong">{app.lut.file_name}</span></div>
      </div>
      <div class="row">
        <div class="label">Spaces</div>
        <div class="value">
          <span class="muted">{cameraName(app.input, app.catalog)} → {gamutLabel(app.output.gamut, app.catalog)} · {transferLabel(app.output)}</span>
          <button class="btn plain" onclick={() => (app.view = "matrix")}>Change…</button>
        </div>
      </div>
      <div class="row">
        <div class="label">Brilliance<div class="sub">Auto freezes it if colours darken as exposure rises</div></div>
        <div class="value">
          <Segmented
            bind:value={getBrl, setBrl}
            label="Brilliance"
            options={[
              { value: "auto", label: "Auto" },
              { value: "free", label: "Fit" },
              { value: "frozen", label: "Keep preset" },
            ]}
          />
        </div>
      </div>
      <div class="row">
        <div class="label">Smoothing<div class="sub">Holds the look closer to its plain starting point: simpler settings, a little less match</div></div>
        <div class="value">
          <Segmented
            bind:value={app.match.regularization}
            label="Smoothing"
            options={[
              { value: 0, label: "Off" },
              { value: 0.1, label: "Light" },
              { value: 0.3, label: "Strong" },
            ]}
          />
        </div>
      </div>
      <div class="row">
        <div class="label">
          Tone Tint<div class="sub">Carry the LUT's gray tint at every level as its own menu in the DCTL, independent of look and tonescale</div>
        </div>
        <div class="value"><Toggle bind:checked={app.match.tone_tint} label="Tone Tint" /></div>
      </div>
      <div class="row">
        <div class="label">
          Hold with any tonescale<div class="sub">Keeps the look's saturation and hue when you pick another Tonescale Preset in Resolve, and similar LUTs similar. Off can get a little closer with the LUT's own tonescale</div>
        </div>
        <div class="value"><Toggle bind:checked={app.match.any_tonescale} label="Hold with any tonescale" /></div>
      </div>
      <div class="row">
        <div class="label">
          Hue Shaping<div class="sub">Follow the LUT's saturation and hue per hue, beyond OpenDRT's own controls; its own menu in the DCTL. Built so it can't fold or band colours</div>
        </div>
        <div class="value"><Toggle bind:checked={app.match.hue_shape} label="Hue Shaping" /></div>
      </div>
      {#if app.match.hue_shape}
        <div class="row">
          <div class="label">
            Film Layers<div class="sub">Follows hue warping that changes with exposure and saturation, as a print film's dyes do. Light on the GPU, and proven never to fold colours</div>
          </div>
          <div class="value"><Toggle bind:checked={app.match.hue_layers} label="Film Layers" /></div>
        </div>
        <div class="row">
          <div class="label">
            TPS3D<div class="sub">Extra pass on top for a closer match. Heavy on the GPU; try it only when the match isn't close enough. Folds are checked for by scanning, not proven absent</div>
          </div>
          <div class="value"><Toggle bind:checked={app.match.tps3d} label="TPS3D" /></div>
        </div>
      {/if}
      <div class="row">
        <div class="label">
          Noise<div class="sub">
            {#if !app.match.hue_shape && noiseLevels.find((l) => l.id === getNoise())?.shapeOnly}
              Works through Hue Shaping, which is off; choose an "At most" level to cap noise without it
            {:else}
              {noiseLevels.find((l) => l.id === getNoise())?.hint}
            {/if}
          </div>
        </div>
        <div class="value">
          <select bind:value={getNoise, setNoise} aria-label="Noise">
            {#each noiseLevels as l (l.id)}
              <option value={l.id} disabled={!app.match.hue_shape && l.shapeOnly}>{l.label}</option>
            {/each}
          </select>
        </div>
      </div>
      <div class="row">
        <div class="label">Effort</div>
        <div class="value">
          <Segmented
            bind:value={getEffort, setEffort}
            label="Effort"
            options={[
              { value: "quick", label: "Quick" },
              { value: "standard", label: "Standard" },
              { value: "thorough", label: "Thorough" },
            ]}
          />
        </div>
      </div>
      <div class="row go">
        {#if app.odrtRunning}
          <div class="spinner"></div>
          <span class="muted">Fitting the tonescale, then the look… {elapsed.toFixed(0)} s</span>
        {:else if app.odrtError}
          <span class="err"><Icon name="warn" /> {app.odrtError}</span>
        {/if}
        <span class="grow"></span>
        <button class="btn primary large" onclick={run} disabled={app.odrtRunning}><Icon name="play" size={14} /> Match OpenDRT</button>
      </div>
    </div>

    {#if m}
      <div class="results fade-in" class:stale={app.odrtRunning}>
        <div class="group-title">Result — mean {metric} over {m.samples_used} samples · {fmt(m.seconds, m.seconds < 10 ? 1 : 0)} s{#if m.reused?.length}, reusing {m.reused.length} earlier {m.reused.length === 1 ? "step" : "steps"}{/if}</div>
        <div class="card">
          {#each bars as b (b.label)}
            <div class="bar">
              <div class="bl">
                <div class="strong">{b.label}</div>
                <div class="sub muted">{b.sub}</div>
              </div>
              <div class="track"><div class="fill" class:best={b.label === "Fitted"} style="width:{(100 * b.s.mean) / scale}%"></div></div>
              <div class="bv num">
                <b>{fmt(b.s.mean)}</b> <span class="faint">p95 {fmt(b.s.p95)} · max {fmt(b.s.max)}</span>
                {#if b.s.gray_mean !== undefined}<div class="faint">gray axis {fmt(b.s.gray_mean)}</div>{/if}
              </div>
            </div>
          {/each}
          {#if tones}
            <div class="sub muted">With OpenDRT's {tones.n} tonescales instead: mean {fmt(tones.mean)}, most {fmt(tones.worst[1])} ({tones.worst[0]}), against the LUT's colour at the same brightness.</div>
          {/if}
        </div>

        {#if gray.length}
          <div class="group-title">Gray axis — cast from D65</div>
          <div class="card gray">
            {#if m.white}
              <div class="stats num">
                <div><b>{m.white[0].name ?? "Custom"}</b><span class="sub muted">the LUT's white · {whiteXy(m.white[0])}</span></div>
                <div><b>{m.white[1].name ?? "Custom"}</b><span class="sub muted">the preset's white · {whiteXy(m.white[1])}</span></div>
              </div>
            {/if}
            {#if hasFitted}
              <div class="gray-head">
                <span class="muted">{showFitted ? `The fitted OpenDRT${tintOn ? ", with its Tone Tint" : ""}` : "The LUT"}</span>
                <Segmented
                  bind:value={grayView}
                  label="Gray axis view"
                  options={[
                    { value: "lut", label: "LUT" },
                    { value: "fitted", label: "Fitted" },
                  ]}
                />
              </div>
            {/if}
            <div class="strip" role="img" aria-label="Gray-axis cast by exposure">
              <div class="jnd" style="bottom:{(100 * VISIBLE_DUV) / grayScale}%" title="Δu′v′ {VISIBLE_DUV}: a clearly visible cast"></div>
              {#each gray as p (p.stops)}
                <div class="col" class:dim={p.l < VISIBLE_L} title="{p.stops >= 0 ? '+' : ''}{p.stops} stops · {fmt(p.nits, 2)} nits · Δu′v′ {fmt(p.duv, 4)} · {castName(p)}">
                  <div class="g" style="height:{Math.min(100, (100 * p.duv) / grayScale)}%; background:{castColour(p)}"></div>
                </div>
              {/each}
            </div>
            <div class="axis num faint">
              {#each gray as p (p.stops)}<span>{p.stops >= 0 ? "+" : ""}{p.stops}</span>{/each}
            </div>
            <div class="sub muted">
              {#if grayWorst && grayWorst.duv > VISIBLE_DUV}
                Largest visible cast Δu′v′ {fmt(grayWorst.duv, 4)}, {castName(grayWorst)}, at {grayWorst.stops >= 0 ? "+" : ""}{grayWorst.stops} stops.
                {#if !showFitted && !tintOn}Tone Tint can carry it.{/if}
              {:else}
                Neutral to within Δu′v′ {fmt(grayWorst?.duv ?? 0, 4)}.
              {/if}
              Faded bars are too dark to see (L* below {VISIBLE_L}).
            </div>
          </div>
        {/if}

        {#if m.noise && noiseNums}
          <div class="group-title">Noise — compared with the LUT</div>
          <div class="card gray">
            <div class="gray-head">
              <span class="muted">×1 is as noisy as the LUT; lower is quieter</span>
              <Segmented
                bind:value={noiseView}
                label="Noise view"
                options={[
                  { value: "brightness", label: "Brightness" },
                  { value: "colour", label: "Colour" },
                ]}
              />
            </div>
            <div class="stats num">
              {#if noiseNums.mid != null}<div><b>×{fmt(noiseNums.mid, 2)}</b><span class="sub muted">typical colour</span></div>{/if}
              <div><b>×{fmt(noiseNums.p95, 2)}</b><span class="sub muted">95% of colours are below this</span></div>
              <div>
                <b class:over={noiseNums.max > 1.3}>×{fmt(noiseNums.max, 2)}</b>
                <span class="sub muted">
                  noisiest colour{#if noiseView === "brightness" && m.noise.worst}:
                    <span class="sw" style="background:lab({m.noise.worst.lab[0]}% {m.noise.worst.lab[1]} {m.noise.worst.lab[2]})"></span>
                    {m.noise.worst.colour}, {signed(m.noise.worst.stops)} stops{/if}
                </span>
              </div>
            </div>
            {#if noiseStops.length}
              <div class="strip tall" role="img" aria-label="Noise against the LUT by exposure">
                <div class="jnd" style="bottom:{100 / noiseScale}%" title="×1: as noisy as the LUT"></div>
                {#each noiseStops as p (p.stops)}
                  <div class="col nz" title="{signed(p.stops)} stops · typical ×{fmt(p.mid, 2)} · noisiest ×{fmt(p.max, 2)}">
                    <div class="g" style="height:{(100 * p.mid) / noiseScale}%"></div>
                    <div class="tick" class:over={p.max > 1.3} style="bottom:{(100 * p.max) / noiseScale}%"></div>
                  </div>
                {/each}
              </div>
              <div class="axis num faint">{#each noiseStops as p (p.stops)}<span>{signed(p.stops)}</span>{/each}</div>
              <div class="sub muted">
                By exposure, in stops from middle gray. Bars: typical colour; marks: noisiest colour; dashed line: the LUT.
                {#if m.noise.stock_brightness}Stock OpenDRT's brightness noise: ×{fmt(m.noise.stock_brightness[0], 2)} for 95% of colours, ×{fmt(m.noise.stock_brightness[1], 2)} at worst.{/if}
              </div>
            {/if}
          </div>
        {/if}

        <div class="group-title">Safety checks</div>
        <div class="group">
          <div class="row" class:bad={!m.safety.finite_in_range}>
            <Icon name={m.safety.finite_in_range ? "check" : "warn"} />
            <div class="label">Output stays finite and in range</div>
          </div>
          <div class="row" class:bad={m.safety.reversals.length > 0}>
            <Icon name={m.safety.reversals.length ? "warn" : "check"} />
            <div class="label">
              Brightness never falls as exposure rises
              {#each m.safety.reversals.slice(0, 3) as r (r.colour)}
                <div class="sub">{r.colour}: −{fmt(r.drop_percent, 1)}% at {r.at_stops >= 0 ? "+" : ""}{r.at_stops} stops</div>
              {/each}
            </div>
          </div>
          <div class="row" class:bad={!smoothOk}>
            <Icon name={smoothOk ? "check" : "warn"} />
            <div class="label">
              Smooth like the stock looks
              <div class="sub num">sharpest transition {fmt(m.safety.roughness, 3)} vs {fmt(m.safety.stock_roughness, 3)} for stock</div>
            </div>
          </div>
          {#if m.noise}
            {@const quiet = m.noise.brightness_p95 <= 1.3}
            <div class="row" class:bad={!quiet}>
              <Icon name={quiet ? "check" : "warn"} />
              <div class="label">
                Noise stays close to the LUT's
                <div class="sub num">95% of colours below ×{fmt(m.noise.brightness_p95, 2)} the LUT's brightness noise (limit ×1.30)</div>
              </div>
            </div>
          {/if}
          {#if m.safety.folds !== undefined}
            <div class="row" class:bad={!foldsOk}>
              <Icon name={foldsOk ? "check" : "warn"} />
              <div class="label">
                Neighbouring colours never swap order
                <div class="sub num">{m.safety.folds} fold{m.safety.folds === 1 ? "" : "s"} vs {m.safety.stock_folds ?? 0} for stock</div>
              </div>
            </div>
          {/if}
          {#each m.notes as n}
            <div class="row note"><Icon name="info" /><div class="label sub">{n}</div></div>
          {/each}
        </div>

        <div class="group-title">Save</div>
        <div class="group">
          <div class="row">
            <div class="label">Preset name</div>
            <div class="value">
              <input type="text" bind:value={presetName} maxlength="60" spellcheck="false" aria-label="Preset name" />
              <button class="btn primary" onclick={save} disabled={!presetName.trim()}>Save to Library</button>
            </div>
          </div>
        </div>
        <p class="faint small">Presets are kept only on this computer, in your preset library.</p>
      </div>
    {/if}
  </div>
{/if}

<style>
  .page {
    max-width: 860px;
    padding: 20px 24px 40px;
  }
  .intro {
    margin: 0 0 18px 2px;
    max-width: 680px;
  }
  .group {
    margin-bottom: 20px;
  }
  .strong {
    font-weight: 500;
  }
  .row.go {
    min-height: 54px;
  }
  .grow {
    flex: 1;
  }
  .err {
    color: var(--red);
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .stale {
    opacity: 0.5;
  }
  .card {
    margin-bottom: 20px;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .bar {
    display: grid;
    grid-template-columns: 220px 1fr 190px;
    align-items: center;
    gap: 14px;
  }
  .bl {
    min-width: 0;
  }
  .bl .sub {
    overflow-wrap: anywhere;
  }
  .track {
    height: 10px;
    border-radius: 5px;
    background: var(--surface-2);
    overflow: hidden;
  }
  .fill {
    height: 100%;
    border-radius: 5px;
    background: color-mix(in srgb, var(--label) 30%, transparent);
    transition: width 0.4s var(--ease);
  }
  .fill.best {
    background: var(--accent);
  }
  .bv {
    font-size: 12px;
  }
  .bv b {
    font-size: 15px;
  }
  .gray {
    gap: 6px;
  }
  .gray-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    margin-bottom: 4px;
  }
  .strip {
    position: relative;
    height: 64px;
    display: flex;
    align-items: flex-end;
    gap: 3px;
    border-bottom: 1px solid var(--separator);
  }
  .strip .col {
    flex: 1;
    height: 100%;
    display: flex;
    align-items: flex-end;
  }
  .strip .col.dim {
    opacity: 0.3;
  }
  .strip .g {
    width: 100%;
    min-height: 2px;
    border-radius: 3px 3px 0 0;
  }
  .stats {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 32px;
    margin-bottom: 8px;
  }
  .stats > div {
    display: flex;
    flex-direction: column;
  }
  .stats b {
    font-size: 17px;
  }
  .stats .over {
    color: var(--amber);
  }
  .sw {
    display: inline-block;
    width: 10px;
    height: 10px;
    border-radius: 3px;
    vertical-align: -1px;
    border: 1px solid var(--label-3);
  }
  .strip.tall {
    height: 92px;
  }
  .strip .nz {
    position: relative;
  }
  .strip .nz .g {
    background: color-mix(in srgb, var(--accent) 55%, transparent);
  }
  .tick {
    position: absolute;
    left: 0;
    right: 0;
    height: 2px;
    border-radius: 1px;
    background: var(--label-2);
  }
  .tick.over {
    background: var(--amber);
  }
  .jnd {
    position: absolute;
    left: 0;
    right: 0;
    border-top: 1px dashed color-mix(in srgb, var(--label) 30%, transparent);
    pointer-events: none;
  }
  .axis {
    display: flex;
    gap: 3px;
    font-size: 10.5px;
  }
  .axis span {
    flex: 1;
    text-align: center;
  }
  .row > :global(svg) {
    flex: none;
    color: var(--green);
  }
  .row.bad > :global(svg) {
    color: var(--amber);
  }
  .row.note > :global(svg) {
    color: var(--label-3);
  }
  .row .label {
    min-width: 0;
  }
  .row.note .label {
    flex: 1;
    white-space: normal;
  }
  input[type="text"] {
    width: 260px;
  }
  .small {
    font-size: 11.5px;
    margin: -10px 0 0 12px;
  }
</style>
