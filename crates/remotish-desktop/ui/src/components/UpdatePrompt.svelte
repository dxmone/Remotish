<script lang="ts">
  // Automatisk uppdatering: en ny version är nedladdad. "Installera nu" startar installationen och
  // stänger appen, "Senare" döljer frågan till nästa start (installeras även från Inställningar).
  import { onMount } from "svelte";
  import { Download, X } from "@lucide/svelte";
  import { updateApi, type UpdateAvailable } from "../lib/api-data";
  import { app } from "../lib/state.svelte";

  let ready = $state<UpdateAvailable | null>(null);
  const openSessions = $derived(app.tabs.filter((t) => t.session !== undefined).length);

  onMount(() => {
    const off = updateApi.onReady((a) => (ready = a));
    // Inställningssidan kan också be om frågan (efter en manuell nedladdning).
    const show = (e: Event) => (ready = (e as CustomEvent<UpdateAvailable>).detail);
    addEventListener("remotish-update-ready", show);
    return () => {
      off.then((f) => f());
      removeEventListener("remotish-update-ready", show);
    };
  });

  async function later() {
    ready = null;
    await updateApi.postpone().catch(() => {});
  }
  async function install() {
    await app.run(() => updateApi.install());
  }
</script>

{#if ready}
  <div class="update" role="alertdialog" aria-labelledby="update-title" data-testid="update-prompt">
    <div class="icon"><Download size={18} /></div>
    <div class="body">
      <div class="title" id="update-title">Remotish {ready.version} är klar att installera</div>
      <div class="desc">
        Appen stängs medan uppdateringen installeras och startar sedan igen.
        {#if openSessions > 0}<b data-testid="update-open-sessions">{openSessions} {openSessions === 1 ? "öppen session stängs" : "öppna sessioner stängs"}.</b>{/if}
      </div>
      <div class="actions">
        <button class="btn primary sm" onclick={install} data-testid="update-install-now">Installera nu</button>
        <button class="btn ghost sm" onclick={later} data-testid="update-later">Senare</button>
      </div>
    </div>
    <button class="btn ghost icon close" title="Senare" aria-label="Stäng" onclick={later}><X size={14} /></button>
  </div>
{/if}

<style>
  .update {
    position: fixed;
    right: 16px;
    bottom: 40px;
    z-index: 60;
    display: flex;
    gap: 12px;
    width: 360px;
    padding: 14px 14px 12px;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--bg-elevated);
    box-shadow: 0 12px 32px rgba(0, 0, 0, 0.35);
  }
  .icon {
    color: var(--accent);
    padding-top: 2px;
  }
  .body {
    flex: 1;
    min-width: 0;
  }
  .title {
    font-weight: 600;
    margin-bottom: 4px;
  }
  .desc {
    color: var(--text-muted);
    font-size: 12px;
    line-height: 1.45;
  }
  .actions {
    display: flex;
    gap: 8px;
    margin-top: 10px;
  }
  .close {
    align-self: flex-start;
  }
</style>
