<script lang="ts">
  // The camera space a LUT expects and the display it renders to, as menus.
  import type { CineonGamut, Gamut, InputSpace, OutputSpace } from "../api";
  import { app } from "../state.svelte";

  let {
    input,
    output,
    show = "both",
    disabled = false,
    onchange,
  }: {
    input: InputSpace;
    output: OutputSpace;
    show?: "input" | "output" | "both";
    disabled?: boolean;
    onchange: (s: { input?: InputSpace; output?: OutputSpace }) => void;
  } = $props();

  const cat = $derived(app.catalog);
  const camera = $derived(cat?.cameras.find((c) => c.id === input.id));
  const t = $derived(output.transfer);
  const transfer = $derived(t.kind === "pq" ? "pq" : t.gamma.toFixed(1));
  function setTransfer(k: string) {
    onchange({
      output: { ...output, transfer: k === "pq" ? { kind: "pq", peak_nits: t.kind === "pq" ? t.peak_nits : 1000 } : { kind: "gamma", gamma: Number(k) } },
    });
  }
</script>

<div class="spaces">
  {#if show !== "output"}
    <select value={input.id} onchange={(e) => onchange({ input: { ...input, id: e.currentTarget.value } })} aria-label="Input space" {disabled}>
      {#each cat?.cameras ?? [] as c (c.id)}<option value={c.id}>{c.name}</option>{/each}
    </select>
    {#if camera?.has_ei}
      <select value={input.arri_ei} onchange={(e) => onchange({ input: { ...input, arri_ei: Number(e.currentTarget.value) } })} aria-label="ARRI EI" {disabled}>
        {#each cat?.arri_eis ?? [] as ei (ei)}<option value={ei}>EI {ei}</option>{/each}
      </select>
    {/if}
    {#if camera?.has_gamuts}
      <select
        value={input.cineon_gamut ?? "rec709"}
        onchange={(e) => onchange({ input: { ...input, cineon_gamut: e.currentTarget.value as CineonGamut } })}
        aria-label="Cineon primaries"
        title="What the picture had before Cineon"
        {disabled}
      >
        {#each cat?.cineon_gamuts ?? [] as [id, name] (id)}<option value={id}>{name}</option>{/each}
      </select>
    {/if}
  {/if}
  {#if show === "both"}<span class="faint">→</span>{/if}
  {#if show !== "input"}
    <select value={output.gamut} onchange={(e) => onchange({ output: { ...output, gamut: e.currentTarget.value as Gamut } })} aria-label="Output gamut" {disabled}>
      {#each cat?.gamuts ?? [] as [id, name] (id)}<option value={id}>{name}</option>{/each}
    </select>
    <select value={transfer} onchange={(e) => setTransfer(e.currentTarget.value)} aria-label="Output gamma or PQ" {disabled}>
      {#each ["2.2", "2.4", "2.6"] as g (g)}<option value={g}>Gamma {g}</option>{/each}
      <option value="pq">PQ</option>
    </select>
    {#if t.kind === "pq"}
      <select
        value={t.peak_nits}
        onchange={(e) => onchange({ output: { ...output, transfer: { kind: "pq", peak_nits: Number(e.currentTarget.value) } } })}
        aria-label="PQ peak"
        {disabled}
      >
        {#each cat?.pq_peaks ?? [] as p (p)}<option value={p}>{p} nits</option>{/each}
      </select>
    {/if}
  {/if}
</div>

<style>
  .spaces {
    display: flex;
    flex-wrap: wrap;
    justify-content: inherit;
    align-items: center;
    gap: 6px;
  }
</style>
