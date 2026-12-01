<script lang="ts">
  // Starta sessionslogg till fil (Arkiv → Logga session). %H = värd, %Y %M %D = datum.
  import { FolderOpen, FileText } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import { app } from "../../lib/state.svelte";
  import { termApi } from "../../lib/api-term";
  import { errorText } from "../../lib/api";

  let { id, onclose }: { id: number; onclose: () => void } = $props();

  let path = $state("");
  let timestamps = $state(true);
  let busy = $state(false);

  $effect(() => {
    termApi.logDefault(id).then((p) => {
      if (!path) path = p;
    });
  });

  async function browse() {
    const [p] = (await app.run(() => termApi.pick("save", "Sessionslogg", [["Loggfil", ["log", "txt"]]], path.split(/[\\/]/).pop()))) ?? [];
    if (p) path = p;
  }

  async function start(e: Event) {
    e.preventDefault();
    busy = true;
    try {
      const p = await termApi.logStart(id, path, timestamps);
      app.toast(`Loggar till ${p}`, "success");
      onclose();
    } catch (err) {
      app.toast(errorText(err), "error");
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Logga session" subtitle="Allt som visas i terminalen skrivs till filen." width={520} {onclose}>
  <form id="log-form" onsubmit={start}>
    <div class="field">
      <label for="log-path">Loggfil</label>
      <div class="row">
        <input id="log-path" class="input mono" bind:value={path} data-testid="log-path" />
        <button type="button" class="btn icon" title="Bläddra" aria-label="Bläddra" onclick={browse}><FolderOpen size={15} /></button>
      </div>
      <span class="hint">%H ersätts med värden, %Y, %M och %D med datum.</span>
    </div>
    <label class="check"><input type="checkbox" bind:checked={timestamps} data-testid="log-timestamps" />Tidsstämpel på varje rad</label>
  </form>
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Avbryt</button>
    <button class="btn primary" type="submit" form="log-form" disabled={busy || !path.trim()} data-testid="log-start"><FileText size={14} />Starta loggning</button>
  {/snippet}
</Modal>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
  .row {
    display: flex;
    gap: 6px;
  }
  .hint {
    font-size: var(--text-xs);
    color: var(--text-faint);
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--text-sm);
  }
  .check input {
    accent-color: var(--accent);
  }
</style>
