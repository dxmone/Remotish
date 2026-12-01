<script lang="ts">
  // Värdnyckelhanteraren (globala inställningar för SSH-värdnycklar): sparade värdnycklar och
  // Telnet/TLS-certifikat med värd, port, typ och fingeravtryck; visa, ta bort, importera (RFC 4716-
  // nyckelfiler `värd[ip]port.pub`, OpenSSH known_hosts) och exportera. Nästa anslutning till en
  // borttagen värd frågar på nytt.
  import { onMount } from "svelte";
  import { Trash2, Eye, Upload, Download } from "@lucide/svelte";
  import { termApi } from "../../lib/api-term";
  import Modal from "../Modal.svelte";
  import { sshApi, type HostKey } from "../../lib/api-ssh";

  let { onclose, onchange }: { onclose: () => void; onchange?: () => void } = $props();
  let keys = $state<HostKey[]>([]);
  let viewing = $state<HostKey | null>(null);
  let error = $state("");
  let notice = $state("");
  /** Värd och port för en nyckelfil som inte säger vilken värd den hör till. */
  let importHost = $state("");
  let importPort = $state(22);

  async function importKeys() {
    const [path] = (await termApi.pick("open", "Importera värdnycklar", [["Nyckelfiler", ["pub", "txt"]], ["Alla filer", ["*"]]]).catch(() => [])) ?? [];
    if (!path) return;
    try {
      const r = await sshApi.importHostKeys(path, importHost.trim() || null, importHost.trim() ? importPort : null);
      notice = `${r.imported} nyckel/nycklar importerades${r.skipped ? ` (${r.skipped} rader hoppades över)` : ""}`;
      error = "";
      await load();
      onchange?.();
    } catch (e) {
      error = String(e);
    }
  }

  async function exportKey(k: HostKey | null) {
    const [path] = (await termApi.pick("save", k ? "Exportera värdnyckeln" : "Exportera alla som known_hosts", [], k ? `${k.host}[${k.host}]${k.port}.pub` : "known_hosts").catch(() => [])) ?? [];
    try {
      const saved = k ? await sshApi.exportHostKey(k, path ?? null) : await sshApi.exportHostKeys(path ?? null);
      notice = `Sparad i ${saved}`;
      error = "";
    } catch (e) {
      error = String(e);
    }
  }

  async function load() {
    try {
      keys = await sshApi.hostKeys();
      error = "";
    } catch (e) {
      error = String(e);
    }
  }

  async function remove(k: HostKey) {
    try {
      await sshApi.deleteHostKey(k);
      if (viewing === k) viewing = null;
      await load();
      onchange?.();
    } catch (e) {
      error = String(e);
    }
  }

  /** Global CA för serverns X.509-värdcertifikat (RFC 6187). */
  let hostCa = $state("");
  async function saveCa() {
    try {
      await sshApi.hostCaSet(hostCa.trim() || null);
      notice = hostCa.trim() ? "CA:n för värdcertifikat sparades" : "Ingen CA för värdcertifikat";
      error = "";
    } catch (e) {
      error = String(e);
    }
  }

  onMount(() => {
    load();
    sshApi.hostCaGet().then((p) => (hostCa = p ?? ""));
  });
</script>

<Modal title="Värdnycklar" subtitle="Kända SSH-värdar och sparade certifikat" width={720} {onclose}>
  {#if error}<p class="error">{error}</p>{/if}
  {#if notice}<p class="faint" data-testid="host-keys-notice">{notice}</p>{/if}
  {#if keys.length === 0}
    <p class="faint" data-testid="host-keys-empty">Inga sparade värdnycklar.</p>
  {:else}
    <table class="list" data-testid="host-keys">
      <thead><tr><th>Värd</th><th>Port</th><th>Typ</th><th>Fingeravtryck</th><th></th></tr></thead>
      <tbody>
        {#each keys as k (k.host + k.port + k.keyType)}
          <tr data-testid="host-key" data-host={k.host} data-port={k.port}>
            <td class="mono">{k.host}</td>
            <td>{k.port}</td>
            <td class="mono">{k.keyType}</td>
            <td class="mono fp" title={k.fingerprint}>{k.fingerprint}</td>
            <td class="act">
              <button class="btn ghost icon sm" title="Visa nyckeln" aria-label="Visa" onclick={() => (viewing = k)} data-testid="host-key-view"><Eye size={14} /></button>
              <button class="btn ghost icon sm" title="Exportera (RFC 4716-nyckelfil)" aria-label="Exportera" onclick={() => exportKey(k)} data-testid="host-key-export"><Download size={14} /></button>
              <button class="btn ghost icon sm" title="Ta bort" aria-label="Ta bort" onclick={() => remove(k)} data-testid="host-key-delete"><Trash2 size={14} /></button>
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
  {#if viewing}
    <div class="view">
      <div class="faint small">{viewing.host}:{viewing.port}</div>
      <textarea class="input mono" readonly rows="4" data-testid="host-key-text">{viewing.key}</textarea>
    </div>
  {/if}
  <div class="imp">
    <input class="input mono" placeholder="Värd (för nyckelfil utan värdnamn)" bind:value={importHost} data-testid="host-keys-import-host" />
    <input class="input" type="number" min="1" max="65535" bind:value={importPort} style="width: 90px" />
    <button class="btn" onclick={importKeys} data-testid="host-keys-import"><Upload size={14} /> Importera…</button>
    <button class="btn" onclick={() => exportKey(null)} disabled={keys.length === 0} data-testid="host-keys-export"><Download size={14} /> Exportera alla…</button>
  </div>
  <div class="imp">
    <input class="input mono" placeholder="CA (PEM) för X.509-värdcertifikat, alla sessioner" bind:value={hostCa} data-testid="host-ca" />
    <button class="btn" onclick={saveCa} data-testid="host-ca-save">Spara CA</button>
  </div>
  {#snippet footer()}
    <button class="btn primary" onclick={onclose} data-testid="host-keys-close">Stäng</button>
  {/snippet}
</Modal>

<style>
  .list {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--text-sm);
  }
  th {
    text-align: left;
    color: var(--text-muted);
    font-weight: 500;
    padding: 4px 6px;
  }
  td {
    padding: 4px 6px;
    border-top: 1px solid var(--border);
  }
  .fp {
    max-width: 280px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .act {
    white-space: nowrap;
    text-align: right;
  }
  .view {
    margin-top: 12px;
    display: grid;
    gap: 4px;
  }
  textarea {
    width: 100%;
    resize: vertical;
    word-break: break-all;
  }
  .imp {
    display: flex;
    gap: 8px;
    margin-top: 14px;
    align-items: center;
  }
  .imp .input:first-child {
    flex: 1;
  }
  .error {
    color: var(--danger);
  }
</style>
