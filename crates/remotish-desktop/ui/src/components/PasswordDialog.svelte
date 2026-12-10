<script lang="ts">
  // Lösenordsfråga innan en anslutning startas (SSH, VNC, inbyggd RDP utan sparat lösenord).
  import { KeyRound } from "@lucide/svelte";
  import Modal from "./Modal.svelte";
  import { app } from "../lib/state.svelte";
  import { api } from "../lib/api";

  const req = app.passwordRequest!;
  let username = $state(req.username ?? "");
  let password = $state("");

  // Flera anslutningar på en gång: Avbryt stoppar alla som väntar på lösenord, inte bara den här.
  const queued = app.passwordsQueued;
  // Samma användare och lösenord till alla som väntar (förvalt): man anger dem bara en gång.
  let forAll = $state(true);

  function cancel() {
    app.cancelPasswords();
  }

  async function ok(e: Event) {
    e.preventDefault();
    const rest = queued && forAll ? app.takeQueuedPasswords() : [];
    if (!rest.length) app.passwordRequest = null;
    const user = username || null;
    await app.run(() => api.connectWithPassword(req.requestId, user, password));
    // De övriga använder samma inloggning; deras eget användarnamn gäller om inget angavs.
    for (const r of rest) await app.run(() => api.connectWithPassword(r.requestId, user ?? r.username ?? null, password));
  }
</script>

<Modal title="Logga in" subtitle="{req.title} · {req.host}" onclose={cancel} width={400}>
  <form id="pw" onsubmit={ok}>
    <div class="who">
      <div class="badge"><KeyRound size={18} /></div>
      <div class="muted">
        {req.protocol} kräver inloggning. Lösenordet sparas inte.
        {#if queued}<br /><span data-testid="password-queued">{queued} {queued === 1 ? "anslutning till väntar" : "anslutningar till väntar"} – Avbryt stoppar alla.</span>{/if}
      </div>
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
    {#if queued}
      <label class="all"><input type="checkbox" bind:checked={forAll} data-testid="password-for-all" /> Använd för alla {queued + 1} anslutningarna</label>
    {/if}
  </form>
  {#snippet footer()}
    <button class="btn" onclick={cancel} data-testid="password-cancel">{queued ? "Avbryt alla" : "Avbryt"}</button>
    <button class="btn primary" type="submit" form="pw" data-testid="password-ok">{queued && forAll ? "Anslut alla" : "Anslut"}</button>
  {/snippet}
</Modal>

<style>
  .all {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--text-sm);
  }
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
