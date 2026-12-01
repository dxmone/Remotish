<script lang="ts">
  // Synkmappar: Active Directory → anslutningsmapp, KeePass → inloggningsuppgifter.
  import { Network, KeyRound, TriangleAlert, CircleCheck } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import PathField from "./PathField.svelte";
  import { dataApi, type AdForm, type KeePassForm, type SyncOutcome } from "../../lib/api-data";
  import { errorText } from "../../lib/api";
  import { data } from "../../lib/data.svelte";
  import { app } from "../../lib/state.svelte";

  let { source }: { source: "ad" | "keepass" } = $props();

  let ad = $state<AdForm>({ url: "ldap://", user: "", password: "", baseDn: "", includeDisabled: false, noTlsVerify: false, ouSubfolders: true, folder: "Active Directory", protocol: "Rdp" });
  let kp = $state<KeePassForm>({ path: "", password: "", keyfile: "", folder: "KeePass" });
  let busy = $state(false);
  let error = $state("");
  let result = $state<SyncOutcome | null>(null);

  async function submit(e: Event) {
    e.preventDefault();
    busy = true;
    error = "";
    result = null;
    try {
      result = source === "ad" ? await dataApi.syncAd($state.snapshot(ad)) : await dataApi.syncKeePass($state.snapshot(kp));
      await app.refreshTree();
      app.expanded[result.folder] = true;
      app.selected = result.folder;
    } catch (err) {
      error = errorText(err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal
  title={source === "ad" ? "Synka från Active Directory" : "Synka från KeePass"}
  subtitle={source === "ad"
    ? "Datorobjekt blir anslutningar i en synkmapp. Nya datorer läggs till, ändrade uppdateras och borttagna tas bort."
    : "Poster blir inloggningsuppgifter; lösenorden skyddas med Windows DPAPI. Grupper blir undermappar."}
  width={560}
  onclose={() => !busy && data.close()}
>
  <form id="sync" onsubmit={submit} data-testid="sync-dialog">
    {#if source === "ad"}
      <div class="field">
        <label for="ad-url">Server</label>
        <input id="ad-url" class="input mono" bind:value={ad.url} placeholder="ldaps://dc01.domän.se" autocomplete="off" spellcheck="false" data-testid="ad-url" />
      </div>
      <div class="form-row">
        <div class="field">
          <label for="ad-user">Användare</label>
          <input id="ad-user" class="input" bind:value={ad.user} placeholder="användare@domän.se" autocomplete="off" data-testid="ad-user" />
        </div>
        <div class="field">
          <label for="ad-pw">Lösenord</label>
          <input id="ad-pw" class="input" type="password" bind:value={ad.password} autocomplete="off" data-testid="ad-password" />
        </div>
      </div>
      <div class="field">
        <label for="ad-base">Bas-DN</label>
        <input id="ad-base" class="input mono" bind:value={ad.baseDn} placeholder="OU=Servrar,DC=domän,DC=se" spellcheck="false" data-testid="ad-base" />
      </div>
      <div class="form-row">
        <div class="field">
          <label for="ad-folder">Mapp under Anslutningar</label>
          <input id="ad-folder" class="input" bind:value={ad.folder} data-testid="ad-folder" />
        </div>
        <div class="field">
          <label for="ad-proto">Protokoll för nya</label>
          <select id="ad-proto" class="input" bind:value={ad.protocol}>
            <option value="Rdp">RDP</option>
            <option value="Ssh">SSH</option>
            <option value="Vnc">VNC</option>
            <option value="Telnet">Telnet</option>
          </select>
        </div>
      </div>
      <div class="checks">
        <label class="check"><input type="checkbox" bind:checked={ad.ouSubfolders} /> OU-strukturen som undermappar</label>
        <label class="check"><input type="checkbox" bind:checked={ad.includeDisabled} /> Ta med inaktiverade datorkonton</label>
        <label class="check"><input type="checkbox" bind:checked={ad.noTlsVerify} /> Kontrollera inte certifikatet <span class="sub">(ldaps, självsignerat)</span></label>
      </div>
    {:else}
      <div class="field">
        <label for="kp-path">Databas</label>
        <PathField id="kp-path" bind:value={kp.path} testid="kp-path" placeholder="C:\…\lösenord.kdbx" pick={{ title: "Välj KeePass-databas", filters: [["KeePass", ["kdbx"]]] }} />
      </div>
      <div class="form-row">
        <div class="field">
          <label for="kp-pw">Huvudlösenord</label>
          <input id="kp-pw" class="input" type="password" bind:value={kp.password} autocomplete="off" data-testid="kp-password" />
        </div>
        <div class="field">
          <label for="kp-folder">Mapp under Inloggningsuppgifter</label>
          <input id="kp-folder" class="input" bind:value={kp.folder} data-testid="kp-folder" />
        </div>
      </div>
      <div class="field">
        <label for="kp-key">Nyckelfil <span class="faint">(valfri)</span></label>
        <PathField id="kp-key" bind:value={kp.keyfile} pick={{ title: "Välj nyckelfil", filters: [["Nyckelfil", ["keyx", "key"]]] }} />
      </div>
    {/if}
    {#if error}
      <div class="form-error" role="alert" data-testid="sync-error"><TriangleAlert size={15} /> {error}</div>
    {/if}
    {#if result}
      <div class="form-ok" data-testid="sync-result">
        <CircleCheck size={15} />
        {result.found} hittade · {result.added} nya · {result.updated} ändrade · {result.removed} borttagna
      </div>
    {/if}
  </form>
  {#snippet footer()}
    <span class="footer-hint">
      {#if busy}<span class="spinner"></span> Synkar…{:else if source === "ad"}<Network size={14} /> Lösenordet sparas inte{:else}<KeyRound size={14} /> Huvudlösenordet sparas inte{/if}
    </span>
    <button class="btn" onclick={() => data.close()} disabled={busy}>{result ? "Stäng" : "Avbryt"}</button>
    <button class="btn primary" type="submit" form="sync" disabled={busy} data-testid="sync-ok">{result ? "Synka igen" : "Synka"}</button>
  {/snippet}
</Modal>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
  .checks {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
</style>
