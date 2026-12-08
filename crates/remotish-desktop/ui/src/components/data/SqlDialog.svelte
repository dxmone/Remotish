<script lang="ts">
  // Öppna en Rocket-miljö på SQL Server (motsvarar det gamla gränssnittets sql_dialog.rs).
  import { onMount } from "svelte";
  import { Database, TriangleAlert, WifiOff } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import { dataApi, type SqlForm } from "../../lib/api-data";
  import { errorText } from "../../lib/api";
  import { data } from "../../lib/data.svelte";
  import { app } from "../../lib/state.svelte";

  let {
    prefill,
    name = "",
    remember: rememberInitial = false,
    initialError = "",
  }: { prefill?: SqlForm; name?: string; remember?: boolean; initialError?: string } = $props();

  const blank: SqlForm = { server: "localhost", instance: "", port: "", database: "", auth: 0, username: "", password: "", token: "", trustCert: true };
  let f = $state<SqlForm>((() => ({ ...blank, ...(prefill ?? {}) }))());
  let auths = $state<{ code: number; label: string }[]>([]);
  let busy = $state(false);
  let error = $state((() => initialError)());
  /** Spara lösenordet/token (DPAPI-skyddat) så att databasen öppnas direkt vid nästa start. */
  let remember = $state((() => rememberInitial)());
  /** Databasen kunde inte nås men en offlinekopia finns. */
  let offline = $state<import("../../lib/api-data").OfflineInfo | null>(null);

  async function openOffline() {
    if (busy) return;
    busy = true;
    try {
      const n = await dataApi.openSqlOffline($state.snapshot(f));
      app.toast(`Offline: öppnade den lokala kopian av ${f.database} (${n} objekt) – ändringar synkas när databasen nås igen`, "info");
      data.close();
    } catch (err) {
      error = errorText(err);
    } finally {
      busy = false;
    }
  }

  // 1 = SQL-inloggning, 2 = Entra ID-lösenord, 5 = Azure SQL-lösenord; övriga Entra ID-varianter tar en token.
  const usesPassword = $derived([1, 2, 5].includes(f.auth));
  const usesToken = $derived(f.auth !== 0 && !usesPassword);
  const ready = $derived(f.server.trim() !== "" && f.database.trim() !== "");

  onMount(async () => {
    auths = (await app.run(() => dataApi.sqlAuthTypes())) ?? [];
    if (!prefill) {
      // Senast använda databas förifylls (med sparat lösenord).
      const last = await dataApi.lastSql().catch(() => null);
      if (last) {
        f = { ...blank, ...last.form };
        remember = last.remember;
      }
    }
    // Starten kunde inte nå databasen: erbjud offlinekopian direkt.
    if (initialError) offline = await dataApi.offlineInfo($state.snapshot(f)).catch(() => null);
  });

  async function submit(e: Event) {
    e.preventDefault();
    if (!ready || busy) return;
    busy = true;
    error = "";
    offline = null;
    try {
      const n = await dataApi.openSql($state.snapshot(f), remember && (usesPassword || usesToken));
      app.toast(`Öppnade Rocket-databasen ${f.database} (${n} objekt)`, "success");
      data.close();
      await data.checkSync();
    } catch (err) {
      error = errorText(err);
      offline = await dataApi.offlineInfo($state.snapshot(f)).catch(() => null);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Öppna Rocket-databas" subtitle={name ? `Rocket-miljön ${name}` : "Rocket Remote Desktop-miljö på Microsoft SQL Server"} width={540} onclose={() => !busy && data.close()}>
  <form id="sql" onsubmit={submit} data-testid="sql-dialog">
    <div class="form-row" style:--cols="3">
      <div class="field wide">
        <label for="sql-server">Server</label>
        <input id="sql-server" class="input" bind:value={f.server} placeholder="sql01.domän.se" autocomplete="off" data-testid="sql-server" />
      </div>
      <div class="field">
        <label for="sql-port">Port</label>
        <input id="sql-port" class="input" bind:value={f.port} placeholder="1433" inputmode="numeric" data-testid="sql-port" />
      </div>
    </div>
    <div class="form-row">
      <div class="field">
        <label for="sql-instance">Instans</label>
        <input id="sql-instance" class="input" bind:value={f.instance} placeholder="t.ex. SQLEXPRESS" autocomplete="off" />
      </div>
      <div class="field">
        <label for="sql-db">Databas</label>
        <input id="sql-db" class="input" bind:value={f.database} placeholder="RocketRemoteDesktop" autocomplete="off" data-testid="sql-database" />
      </div>
    </div>
    <div class="field">
      <label for="sql-auth">Autentisering</label>
      <select id="sql-auth" class="input" bind:value={f.auth} data-testid="sql-auth">
        {#each auths as a (a.code)}<option value={a.code}>{a.label}</option>{/each}
      </select>
    </div>
    {#if usesPassword}
      <div class="form-row">
        <div class="field">
          <label for="sql-user">Användare</label>
          <input id="sql-user" class="input" bind:value={f.username} autocomplete="off" data-testid="sql-user" />
        </div>
        <div class="field">
          <label for="sql-pw">Lösenord</label>
          <input id="sql-pw" class="input" type="password" bind:value={f.password} autocomplete="off" data-testid="sql-password" />
        </div>
      </div>
    {:else if usesToken}
      <div class="field">
        <label for="sql-token">Åtkomsttoken (Entra ID)</label>
        <input id="sql-token" class="input mono" type="password" bind:value={f.token} autocomplete="off" />
      </div>
    {:else}
      <p class="help">Ansluter som den inloggade Windows-användaren ({app.info?.user ?? ""}).</p>
    {/if}
    {#if usesPassword || usesToken}
      <label class="check"
        ><input type="checkbox" bind:checked={remember} data-testid="sql-remember" /> Kom ihåg {usesToken ? "token" : "lösenordet"}
        <span class="sub">(krypterat för ditt Windows-konto; databasen öppnas direkt vid start)</span></label
      >
    {/if}
    <label class="check"><input type="checkbox" bind:checked={f.trustCert} /> Lita på serverns certifikat <span class="sub">(självsignerade certifikat)</span></label>
    {#if error}
      <div class="form-error" role="alert" data-testid="sql-error"><TriangleAlert size={15} /> {error}</div>
    {/if}
    {#if offline}
      <div class="offline-offer" data-testid="sql-offline-offer">
        <WifiOff size={16} />
        <div>
          <strong>Offlinekopia finns.</strong> Databasen kunde inte nås, men det finns en lokal kopia av {offline.name} från {offline.savedAt} ({offline.objects} objekt).
          Vill du fortsätta offline? Ändringar sparas lokalt och synkas när databasen nås igen; anslutningarna fungerar med lokalt sparade lösenord.
          {#if offline.pending}<div data-testid="sql-offline-pending">{offline.pending} ändringar från förra offlinetiden väntar på synk.</div>{/if}
          {#if !offline.allowed}<div class="form-error">Behörighet saknas: miljön kräver den globala behörigheten OfflineMode.</div>{/if}
        </div>
        <button type="button" class="btn" disabled={busy || !offline.allowed} onclick={openOffline} data-testid="sql-offline">Fortsätt offline</button>
      </div>
    {/if}
  </form>
  {#snippet footer()}
    <span class="footer-hint">
      {#if busy}<span class="spinner"></span> Ansluter till {f.server}…{:else}<Database size={14} /> Databasen öppnas igen vid nästa start{/if}
    </span>
    <button class="btn" onclick={() => data.close()} disabled={busy}>Avbryt</button>
    <button class="btn primary" type="submit" form="sql" disabled={!ready || busy} data-testid="sql-ok">Anslut</button>
  {/snippet}
</Modal>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
  .wide {
    grid-column: span 2;
  }
  .offline-offer {
    display: flex;
    gap: 10px;
    align-items: flex-start;
    padding: 10px;
    border-radius: var(--radius-md);
    border: 1px solid var(--border-strong);
    background: var(--surface);
    font-size: var(--text-sm);
  }
</style>
