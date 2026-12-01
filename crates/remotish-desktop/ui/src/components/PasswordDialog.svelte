<script lang="ts">
  // Lösenordsfråga innan en anslutning startas (SSH, VNC, inbyggd RDP utan sparat lösenord).
  import { KeyRound } from "@lucide/svelte";
  import Modal from "./Modal.svelte";
  import { app } from "../lib/state.svelte";
  import { api } from "../lib/api";

  const req = app.passwordRequest!;
  let username = $state(req.username ?? "");
  let password = $state("");

  function cancel() {
    api.cancelPassword(req.requestId);
    app.passwordRequest = null;
  }

  async function ok(e: Event) {
    e.preventDefault();
    app.passwordRequest = null;
    await app.run(() => api.connectWithPassword(req.requestId, username || null, password));
  }
</script>

<Modal title="Logga in" subtitle="{req.title} · {req.host}" onclose={cancel} width={400}>
  <form id="pw" onsubmit={ok}>
    <div class="who">
      <div class="badge"><KeyRound size={18} /></div>
      <div class="muted">{req.protocol} kräver inloggning. Lösenordet sparas inte.</div>
    </div>
    {#if req.protocol !== "Vnc"}
      <div class="field">
        <label for="pw-user">Användare</label>
        <input id="pw-user" class="input" bind:value={username} autocomplete="off" data-testid="password-user" />
      </div>
    {/if}
    <div class="field">
      <label for="pw-pass">Lösenord</label>
      <!-- svelte-ignore a11y_autofocus -->
      <input id="pw-pass" class="input" type="password" bind:value={password} autofocus data-testid="password-input" />
    </div>
  </form>
  {#snippet footer()}
    <button class="btn" onclick={cancel}>Avbryt</button>
    <button class="btn primary" type="submit" form="pw" data-testid="password-ok">Anslut</button>
  {/snippet}
</Modal>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
  .who {
    display: flex;
    align-items: center;
    gap: 12px;
    font-size: var(--text-sm);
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
</style>
