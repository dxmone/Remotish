<script lang="ts">
  // Skriv ut skärmen eller markeringen med Windows
  // utskrift. Välj skrivare (blir crt.ActivePrinter) och, valfritt, en fil att skriva till – t.ex.
  // en PDF med Microsoft Print to PDF utan dialog.
  import { onMount } from "svelte";
  import { FolderOpen, Printer } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import { app } from "../../lib/state.svelte";
  import { termApi } from "../../lib/api-term";
  import { crtApi, type PrintInfo } from "../../lib/api-crt";
  import { errorText } from "../../lib/api";

  let { id, selection, onclose }: { id: number; selection: string | null; onclose: () => void } = $props();

  let info = $state<PrintInfo | null>(null);
  let printer = $state("");
  let toFile = $state(false);
  let output = $state("");
  let busy = $state(false);
  let error = $state("");

  onMount(() => {
    crtApi.printInfo().then((i) => {
      info = i;
      if (!printer) printer = i.active ?? i.default ?? i.printers[0] ?? "";
      if (i.output) {
        toFile = true;
        output = i.output;
      }
    }).catch((e) => (error = errorText(e)));
  });

  async function browse() {
    const pdf = /pdf/i.test(printer);
    const [p] = (await app.run(() => termApi.pick("save", "Skriv ut till fil", pdf ? [["PDF", ["pdf"]]] : [["Utskriftsfil", ["prn", "xps", "pdf"]]], pdf ? "utskrift.pdf" : "utskrift.prn"))) ?? [];
    if (p) output = p;
  }

  async function print(e: Event) {
    e.preventDefault();
    busy = true;
    error = "";
    try {
      const pages = await crtApi.print(id, selection, printer || null, toFile ? output.trim() || null : null);
      app.toast(`Skrev ut ${pages} ${pages === 1 ? "sida" : "sidor"} på ${printer}${toFile ? ` till ${output}` : ""}`, "success");
      onclose();
    } catch (err) {
      error = errorText(err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title={selection === null ? "Skriv ut skärmen" : "Skriv ut markeringen"} subtitle={selection === null ? "Det som syns i terminalen skrivs ut med ett fast typsnitt." : `${selection.split(/\r?\n/).length} rader markerade.`} width={520} {onclose}>
  <form id="print-form" onsubmit={print}>
    <div class="field">
      <label for="print-printer">Skrivare</label>
      <select id="print-printer" class="input" bind:value={printer} data-testid="print-printer">
        {#each info?.printers ?? [] as p (p)}
          <option value={p}>{p}{p === info?.default ? " (standard)" : ""}</option>
        {/each}
      </select>
    </div>
    <label class="check"><input type="checkbox" bind:checked={toFile} data-testid="print-to-file" />Skriv till fil</label>
    {#if toFile}
      <div class="field">
        <label for="print-output">Fil</label>
        <div class="row">
          <input id="print-output" class="input mono" bind:value={output} placeholder="C:\Utskrifter\skärm.pdf" data-testid="print-output" />
          <button type="button" class="btn icon" title="Bläddra" aria-label="Bläddra" onclick={browse}><FolderOpen size={15} /></button>
        </div>
      </div>
    {/if}
    {#if error}<div class="form-error" role="alert" data-testid="print-error">{error}</div>{/if}
  </form>
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Avbryt</button>
    <button class="btn primary" type="submit" form="print-form" disabled={busy || !printer || (toFile && !output.trim())} data-testid="print-ok"><Printer size={14} />{busy ? "Skriver ut…" : "Skriv ut"}</button>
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
  .row input {
    flex: 1;
  }
</style>
