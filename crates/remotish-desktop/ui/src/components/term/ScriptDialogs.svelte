<script lang="ts">
  // Dialoger från skript (crt.Dialog.MessageBox/Prompt, VBScript MsgBox/InputBox) som modala
  // fönster. Skriptet väntar tills användaren svarar. Monteras en gång i App.svelte och startar
  // terminaltilläggens händelselyssnare.
  import { onMount } from "svelte";
  import { Info, CircleHelp, TriangleAlert, CircleX, ScrollText } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import { term } from "../../lib/term-state.svelte";
  import type { ScriptDialog } from "../../lib/api-term";

  onMount(() => {
    term.init();
  });

  const d = $derived(term.scripts.dialogs[0] as ScriptDialog | undefined);
  let value = $state("");
  let shown = -1;

  $effect(() => {
    if (d && d.id !== shown) {
      shown = d.id;
      value = d.defaultValue;
    }
  });

  const IDOK = 1;
  const IDCANCEL = 2;

  function dismiss(x: ScriptDialog) {
    if (x.kind === "prompt") term.answer(x, null, null);
    else term.answer(x, x.buttons.some((b) => b.value === IDCANCEL) ? IDCANCEL : (x.buttons[0]?.value ?? IDOK), null);
  }

  function ok(e: Event, x: ScriptDialog) {
    e.preventDefault();
    term.answer(x, null, value);
  }

  const icons = { info: Info, question: CircleHelp, warning: TriangleAlert, error: CircleX, none: ScrollText };
</script>

{#if d}
  {#key d.id}
    {@const Icon = icons[d.icon] ?? ScrollText}
    <Modal title={d.title || "Skript"} subtitle={d.script} width={460} onclose={() => dismiss(d)}>
      <div class="msg" data-testid="script-dialog" data-kind={d.kind}>
        <div class="badge {d.icon}"><Icon size={18} /></div>
        <p class="text" data-testid="script-dialog-message">{d.message}</p>
      </div>
      {#if d.kind === "prompt"}
        <form id="sd-prompt" onsubmit={(e) => ok(e, d)}>
          <input class="input" type={d.password ? "password" : "text"} bind:value autocomplete="off" data-testid="script-dialog-input" />
        </form>
      {/if}
      {#snippet footer()}
        {#if d.kind === "prompt"}
          <button class="btn" onclick={() => term.answer(d, null, null)} data-testid="script-dialog-cancel">Avbryt</button>
          <button class="btn primary" type="submit" form="sd-prompt" data-testid="script-dialog-ok">OK</button>
        {:else}
          {#each d.buttons as b, i (b.value)}
            <button class="btn" class:primary={i === 0} onclick={() => term.answer(d, b.value, null)} data-testid="script-dialog-button" data-value={b.value}>{b.label}</button>
          {/each}
        {/if}
      {/snippet}
    </Modal>
  {/key}
{/if}

<style>
  .msg {
    display: flex;
    gap: 14px;
    align-items: flex-start;
  }
  .badge {
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    border-radius: 50%;
    background: var(--accent-soft);
    color: var(--accent);
    flex: none;
  }
  .badge.warning {
    background: color-mix(in srgb, var(--warning) 15%, transparent);
    color: var(--warning);
  }
  .badge.error {
    background: color-mix(in srgb, var(--danger) 14%, transparent);
    color: var(--danger);
  }
  .badge.info {
    background: color-mix(in srgb, var(--info) 14%, transparent);
    color: var(--info);
  }
  .text {
    margin: 6px 0 0;
    white-space: pre-wrap;
    word-break: break-word;
    font-size: var(--text-md);
    line-height: 1.5;
    max-height: 40vh;
    overflow-y: auto;
  }
</style>
