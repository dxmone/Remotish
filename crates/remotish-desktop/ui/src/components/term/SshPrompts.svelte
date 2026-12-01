<script lang="ts">
  // Frågor från sessionerna medan de ansluter: "New Host Key" (Accept once /
  // Accept & save / Avbryt) och varningen för en ändrad värdnyckel, keyboard-interactive (en rad per
  // fråga från servern, t.ex. engångskod) och certifikat för Telnet/TLS som inte godkändes. Sessionen
  // väntar tills användaren svarar. Monteras en gång i App.svelte.
  import { onMount } from "svelte";
  import { KeyRound, ShieldAlert, ShieldQuestion, FileBadge } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import { sshApi, type SshPrompt, type PromptAnswer } from "../../lib/api-ssh";

  let queue = $state<SshPrompt[]>([]);
  let values = $state<string[]>([]);
  let shown = -1;
  const p = $derived(queue[0] as SshPrompt | undefined);

  onMount(() => {
    const offs: Promise<() => void>[] = [];
    offs.push(sshApi.onPrompt((x) => (queue = [...queue.filter((q) => q.id !== x.id), x])));
    offs.push(sshApi.onPromptClosed((id) => (queue = queue.filter((q) => q.id !== id))));
    sshApi.prompts().then((list) => {
      for (const x of list) if (!queue.some((q) => q.id === x.id)) queue = [...queue, x];
    });
    return () => offs.forEach((o) => o.then((f) => f()));
  });

  $effect(() => {
    if (p && p.id !== shown) {
      shown = p.id;
      values = p.prompts.map(() => "");
    }
  });

  async function answer(x: SshPrompt, a: PromptAnswer) {
    queue = queue.filter((q) => q.id !== x.id);
    try {
      await sshApi.reply(x.id, a, a === "responses" ? [...values] : null);
    } catch {
      // Sessionen väntar inte längre (stängd eller tidsgräns).
    }
  }

  function submit(e: Event, x: SshPrompt) {
    e.preventDefault();
    answer(x, "responses");
  }

  const title = (x: SshPrompt) =>
    x.kind === "host-key" ? (x.changed ? "Värdnyckeln har ändrats" : "Ny värdnyckel") : x.kind === "certificate" ? "Certifikatet godkändes inte" : x.name || "Inloggning";
</script>

{#if p}
  {#key p.id}
    <Modal title={title(p)} subtitle={p.session} width={520} onclose={() => answer(p, "cancel")}>
      <div class="ssh" data-testid="ssh-prompt" data-kind={p.kind} data-changed={p.changed}>
        {#if p.kind === "host-key"}
          <div class="head">
            <div class="badge" class:danger={p.changed}>{#if p.changed}<ShieldAlert size={18} />{:else}<ShieldQuestion size={18} />{/if}</div>
            {#if p.changed}
              <p class="text" data-testid="ssh-prompt-warning">
                <strong>Varning – möjligt säkerhetsintrång.</strong> Värdnyckeln som {p.host}:{p.port} skickade stämmer inte med den sparade.
                Någon kan avlyssna anslutningen (mellanhandsattack), eller så har servern fått en ny nyckel. Fortsätt bara om ändringen är väntad.
              </p>
            {:else}
              <p class="text">
                Servern {p.host}:{p.port} har en värdnyckel som inte finns bland de kända värdarna. Kontrollera fingeravtrycket mot serverns
                innan du fortsätter.
              </p>
            {/if}
          </div>
          <dl class="kv">
            <dt>Nyckeltyp</dt><dd class="mono">{p.keyType}</dd>
            <dt>{p.changed ? "Ny nyckel" : "Fingeravtryck"}</dt><dd class="mono" data-testid="ssh-prompt-fingerprint">{p.fingerprint}</dd>
            {#if p.changed && p.savedFingerprint}<dt>Sparad nyckel</dt><dd class="mono" data-testid="ssh-prompt-saved">{p.savedFingerprint}</dd>{/if}
          </dl>
        {:else if p.kind === "certificate"}
          <div class="head">
            <div class="badge danger"><FileBadge size={18} /></div>
            <p class="text">Certifikatet från {p.host}:{p.port} godkändes inte: <strong data-testid="ssh-prompt-problem">{p.problem}</strong>.</p>
          </div>
          <dl class="kv">
            <dt>SHA-256</dt><dd class="mono" data-testid="ssh-prompt-fingerprint">{p.fingerprint}</dd>
          </dl>
        {:else}
          <div class="head">
            <div class="badge"><KeyRound size={18} /></div>
            <p class="text" data-testid="ssh-prompt-instructions">{p.instructions || `${p.user}@${p.host}`}</p>
          </div>
          <form id="ssh-kbd" onsubmit={(e) => submit(e, p)}>
            {#each p.prompts as q, i (i)}
              <label class="field">
                <span data-testid="ssh-prompt-label">{q.text.trim()}</span>
                <input class="input" type={q.echo ? "text" : "password"} autocomplete="off" bind:value={values[i]} data-testid="ssh-prompt-input" />
              </label>
            {/each}
          </form>
        {/if}
      </div>
      {#snippet footer()}
        <button class="btn" onclick={() => answer(p, "cancel")} data-testid="ssh-prompt-cancel">Avbryt</button>
        {#if p.kind === "keyboard-interactive"}
          <button class="btn primary" type="submit" form="ssh-kbd" data-testid="ssh-prompt-ok">OK</button>
        {:else}
          <button class="btn" onclick={() => answer(p, "once")} data-testid="ssh-prompt-once">Godta en gång</button>
          <button class="btn" class:primary={!p.changed} class:danger={p.changed} onclick={() => answer(p, "save")} data-testid="ssh-prompt-save">Godta och spara</button>
        {/if}
      {/snippet}
    </Modal>
  {/key}
{/if}

<style>
  .ssh {
    display: grid;
    gap: 14px;
  }
  .head {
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
  .badge.danger {
    background: color-mix(in srgb, var(--danger) 14%, transparent);
    color: var(--danger);
  }
  .text {
    margin: 4px 0 0;
    font-size: var(--text-md);
    line-height: 1.5;
  }
  .kv {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 6px 14px;
    margin: 0;
  }
  .kv dt {
    color: var(--text-muted);
  }
  .kv dd {
    margin: 0;
    word-break: break-all;
  }
  form {
    display: grid;
    gap: 10px;
  }
  .field {
    display: grid;
    gap: 4px;
  }
</style>
