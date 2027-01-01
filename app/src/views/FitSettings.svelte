<script lang="ts">
  // How OpenDRT is matched to a LUT: one set of settings, shown in OpenDRT Match, Batch and Refit.
  // Rows for a `.group`.
  import { defaultMatchSettings } from "../lib/api";
  import { app } from "../lib/state.svelte";
  import { getBrl, getEffort, getNoise, noiseLevels, setBrl, setEffort, setNoise } from "../lib/match";
  import Segmented from "../lib/ui/Segmented.svelte";
  import Toggle from "../lib/ui/Toggle.svelte";

  let { disabled = false }: { disabled?: boolean } = $props();
  const m = $derived(app.match);
  const noise = $derived(noiseLevels.find((l) => l.id === getNoise(m))!);
  const changed = $derived(JSON.stringify(m) !== JSON.stringify(defaultMatchSettings));
</script>

<fieldset {disabled}>
  <div class="row">
    <div class="label">Brilliance<div class="sub">Auto freezes it if colours darken as exposure rises</div></div>
    <div class="value">
      <Segmented
        bind:value={() => getBrl(m), (v) => setBrl(m, v)}
        label="Brilliance"
        {disabled}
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
        bind:value={m.regularization}
        label="Smoothing"
        {disabled}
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
    <div class="value"><Toggle bind:checked={m.tone_tint} label="Tone Tint" {disabled} /></div>
  </div>
  <div class="row">
    <div class="label">
      Hue Shaping<div class="sub">Follow the LUT's saturation and hue per hue, beyond OpenDRT's own controls. Part of the look; the DCTL can turn it off or down. Built so it can't fold or band colours</div>
    </div>
    <div class="value"><Toggle bind:checked={m.hue_shape} label="Hue Shaping" {disabled} /></div>
  </div>
  {#if m.hue_shape}
    <div class="row">
      <div class="label">
        Film Layers<div class="sub">Follows hue warping that changes with exposure and saturation, as a print film's dyes do. Light on the GPU, and proven never to fold colours</div>
      </div>
      <div class="value"><Toggle bind:checked={m.hue_layers} label="Film Layers" {disabled} /></div>
    </div>
    <div class="row">
      <div class="label">
        TPS3D<div class="sub">Extra pass on top for a closer match. Heavy on the GPU; try it only when the match isn't close enough. Folds are checked for by scanning, not proven absent</div>
      </div>
      <div class="value"><Toggle bind:checked={m.tps3d} label="TPS3D" {disabled} /></div>
    </div>
  {/if}
  <div class="row">
    <div class="label">
      Noise<div class="sub">
        {!m.hue_shape && noise.shapeOnly ? 'Works through Hue Shaping, which is off; choose an "At most" level to cap noise without it' : noise.hint}
      </div>
    </div>
    <div class="value">
      <select bind:value={() => getNoise(m), (v) => setNoise(m, v)} aria-label="Noise">
        {#each noiseLevels as l (l.id)}
          <option value={l.id} disabled={!m.hue_shape && l.shapeOnly}>{l.label}</option>
        {/each}
      </select>
    </div>
  </div>
  <div class="row">
    <div class="label">Effort<div class="sub">How long it searches for a better match</div></div>
    <div class="value">
      {#if changed}<button class="btn plain" onclick={() => (app.match = structuredClone(defaultMatchSettings))}>Use defaults</button>{/if}
      <Segmented
        bind:value={() => getEffort(m), (v) => setEffort(m, v)}
        label="Effort"
        {disabled}
        options={[
          { value: "quick", label: "Quick" },
          { value: "standard", label: "Standard" },
          { value: "thorough", label: "Thorough" },
        ]}
      />
    </div>
  </div>
</fieldset>

<style>
  fieldset {
    all: unset;
    display: block;
  }
</style>
