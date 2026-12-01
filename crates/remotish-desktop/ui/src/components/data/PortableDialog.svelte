<script lang="ts">
  // Skapa portabel version (Miljö → Portabel version): programmet, miljön och
  // inställningarna kopieras till en katalog, t.ex. ett USB-minne, och startar där utan installation.
  import { onMount } from "svelte";
  import { Usb, TriangleAlert, CircleCheck, FolderOpen, Info } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import { dataApi, type PortableInfo, type PortableOutcome } from "../../lib/api-data";
  import { errorText } from "../../lib/api";
  import { data } from "../../lib/data.svelte";
  import { app } from "../../lib/state.svelte";

  let info = $state<PortableInfo | null>(null);
  let destination = $state("");
  let copyProgram = $state(true);
  let busy = $state(false);
  let error = $state("");
  let result = $state<PortableOutcome | null>(null);

  onMount(async () => {
    info = (await app.run(() => dataApi.portableInfo())) ?? null;
  });

  async function browse() {
    const [p] = (await app.run(() => dataApi.pick({ mode: "folder", title: "Välj katalog för den portabla versionen" }))) ?? [];
    if (p) destination = p;
  }

  async function create(e: Event) {
    e.preventDefault();
    if (!destination.trim() || busy) return;
    busy = true;
    error = "";
    try {
      result = await dataApi.portableCreate(destination.trim(), copyProgram);
      app.toast("Den portabla versionen skapades", "success");
    } catch (err) {
      error = errorText(err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Skapa portabel version" subtitle="Använd Remotish på andra datorer utan installation" width={560} onclose={() => !busy && data.close()}>
  {#if result}
    <div class="done" data-testid="portable-done">
      <CircleCheck size={18} />
      <div>
        <div><strong>Klart.</strong> Den portabla versionen finns i <span class="mono" data-testid="portable-destination">{result.destination}</span>.</div>
        <div class="help">{result.files.length} filer kopierades. Starta {result.executable ? "remotish-desktop.exe" : "programmet"} i katalogen; inställningar och miljö sparas i katalogen data bredvid programmet.</div>
      </div>
    </div>
  {:else}
    <form id="portable" onsubmit={create} data-testid="portable-dialog">
      {#if info}
        <div class="advice" class:warn={!info.recommended} data-testid="portable-advice">
          {#if info.recommended}<Info size={15} />{:else}<TriangleAlert size={15} />{/if}
          <span>{info.advice}{info.recommended ? "" : " Det rekommenderas inte för en portabel version."}</span>
        </div>
      {/if}
      <div class="field">
        <label for="pv-dest">Målkatalog</label>
        <div class="with-btn">
          <input id="pv-dest" class="input" bind:value={destination} placeholder="E:\Remotish" autocomplete="off" data-testid="portable-path" />
          <button type="button" class="btn" onclick={browse}><FolderOpen size={14} /> Bläddra…</button>
        </div>
      </div>
      <label class="check"><input type="checkbox" bind:checked={copyProgram} data-testid="portable-copy-program" /> Kopiera programfilerna till målkatalogen</label>
      {#if error}
        <div class="form-error" role="alert" data-testid="portable-error"><TriangleAlert size={15} /> {error}</div>
      {/if}
    </form>
  {/if}
  {#snippet footer()}
    <span class="footer-hint">{#if busy}<span class="spinner"></span> Kopierar filer…{:else}<Usb size={14} /> remotish-portable.json gör katalogen portabel{/if}</span>
    {#if result}
      <button class="btn" onclick={() => dataApi.reveal(result!.destination)}>Visa i Utforskaren</button>
      <button class="btn primary" onclick={() => data.close()}>Stäng</button>
    {:else}
      <button class="btn" onclick={() => data.close()} disabled={busy}>Avbryt</button>
      <button class="btn primary" type="submit" form="portable" disabled={!destination.trim() || busy} data-testid="portable-ok">Skapa</button>
    {/if}
  {/snippet}
</Modal>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
  .with-btn {
    display: flex;
    gap: 6px;
  }
  .with-btn .input {
    flex: 1;
  }
  .advice,
  .done {
    display: flex;
    gap: 8px;
    align-items: flex-start;
    padding: 8px 10px;
    border-radius: var(--radius-md);
    background: var(--accent-soft);
    font-size: var(--text-sm);
  }
  .advice.warn {
    background: color-mix(in srgb, var(--warning, #f5a524) 16%, transparent);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
