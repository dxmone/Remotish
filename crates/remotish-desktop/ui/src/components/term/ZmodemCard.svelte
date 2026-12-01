<script lang="ts">
  // ZMODEM-förlopp i terminalfliken (rz/sz). När fjärrsidan kör rz väljs filer här.
  import { Download, Upload, X, FilePlus2 } from "@lucide/svelte";
  import { app } from "../../lib/state.svelte";
  import { termApi, humanSize, type ZmodemProgress } from "../../lib/api-term";

  let { progress }: { progress: ZmodemProgress } = $props();

  const pct = $derived(progress.total ? Math.min(100, Math.round((progress.bytes / progress.total) * 100)) : null);
  const receiving = $derived(progress.state === "receiving");

  async function pick() {
    const files = await app.run(() => termApi.pick("open-many", "Välj filer att skicka (ZMODEM)"));
    await app.run(() => termApi.zmodemSend(progress.id, files ?? []));
  }
</script>

<div class="zm" data-testid="zmodem-card" data-state={progress.state}>
  <div class="icon" class:recv={receiving}>
    {#if receiving}<Download size={18} />{:else}<Upload size={18} />{/if}
  </div>
  <div class="main">
    <div class="title">
      {#if progress.state === "picking"}
        Fjärrsidan väntar på filer (rz)
      {:else if receiving}
        Tar emot {progress.file || "…"}
      {:else}
        Skickar {progress.file || "…"}
      {/if}
    </div>
    {#if progress.state === "picking"}
      <div class="sub">Välj en eller flera filer att skicka med ZMODEM.</div>
    {:else}
      <div class="meter"><div class="fill" class:indet={pct === null} style:width="{pct ?? 30}%"></div></div>
      <div class="sub">
        <span>{humanSize(progress.bytes)}{progress.total ? ` av ${humanSize(progress.total)}` : ""}{pct !== null ? ` · ${pct}%` : ""}</span>
        {#if receiving}<span class="dir" title={progress.folder}>→ {progress.folder}</span>{/if}
      </div>
    {/if}
  </div>
  {#if progress.state === "picking"}
    <button class="btn sm primary" onclick={pick}><FilePlus2 size={13} />Välj filer…</button>
  {/if}
  <button class="btn ghost icon sm" title="Avbryt överföringen" aria-label="Avbryt ZMODEM" data-testid="zmodem-cancel" onclick={() => app.run(() => termApi.zmodemCancel(progress.id))}><X size={15} /></button>
</div>

<style>
  .zm {
    position: absolute;
    right: 18px;
    bottom: 16px;
    z-index: 4;
    display: flex;
    align-items: center;
    gap: 12px;
    width: 400px;
    max-width: calc(100% - 36px);
    padding: 12px 10px 12px 12px;
    border-radius: var(--radius-lg);
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    box-shadow: var(--shadow-lg);
    animation: rise 180ms var(--ease);
  }
  .icon {
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    border-radius: 10px;
    background: var(--accent-soft);
    color: var(--accent);
    flex: none;
  }
  .icon.recv {
    background: color-mix(in srgb, var(--success) 14%, transparent);
    color: var(--success);
  }
  .main {
    flex: 1;
    min-width: 0;
  }
  .title {
    font-size: var(--text-sm);
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sub {
    display: flex;
    justify-content: space-between;
    gap: 8px;
    margin-top: 4px;
    font-size: var(--text-xs);
    color: var(--text-muted);
  }
  .dir {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-faint);
  }
  .meter {
    height: 5px;
    margin-top: 7px;
    border-radius: 3px;
    background: var(--surface-active);
    overflow: hidden;
  }
  .fill {
    height: 100%;
    border-radius: 3px;
    background: linear-gradient(90deg, var(--accent), var(--info));
    transition: width 200ms var(--ease);
  }
  .fill.indet {
    animation: slide 1.2s infinite var(--ease);
  }
  @keyframes slide {
    from {
      transform: translateX(-100%);
    }
    to {
      transform: translateX(340%);
    }
  }
  @keyframes rise {
    from {
      opacity: 0;
      transform: translateY(8px);
    }
  }
</style>
