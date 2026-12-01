<script lang="ts">
  // Enkel dialog: ett textfält (eller bara ett meddelande) och en bekräftelseknapp.
  import Modal from "./Modal.svelte";

  let { title, label, value, confirm, danger = false, message = "", submit, onclose }: {
    title: string;
    label: string;
    value: string;
    confirm: string;
    danger?: boolean;
    message?: string;
    submit: (v: string) => void | Promise<unknown>;
    onclose: () => void;
  } = $props();

  // Startvärdet kopieras en gång; dialogen redigerar sin egen kopia.
  let text = $state((() => value)());
  let busy = $state(false);

  async function ok(e?: Event) {
    e?.preventDefault();
    if (label && !text.trim()) return;
    busy = true;
    await submit(text.trim());
    busy = false;
    onclose();
  }
</script>

<Modal {title} {onclose} width={420}>
  <form onsubmit={ok} id="text-prompt">
    {#if message}<p class="msg">{message}</p>{/if}
    {#if label}
      <div class="field">
        <label for="tp-input">{label}</label>
        <input id="tp-input" class="input" bind:value={text} autocomplete="off" data-testid="prompt-input" />
      </div>
    {/if}
  </form>
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Avbryt</button>
    <button class="btn {danger ? 'danger' : 'primary'}" form="text-prompt" type="submit" disabled={busy} data-testid="prompt-ok">{confirm}</button>
  {/snippet}
</Modal>

<style>
  .msg {
    margin: 0;
    color: var(--text-muted);
  }
</style>
