<script lang="ts">
  // Sessionsinformation (statusfältets "Protocol: Cipher" och Connection-objektets
  // RemoteIdentString, KexMethods m.fl.): protokoll, serverns version, nyckelutbyte, värdnyckel,
  // chiffer, MAC, komprimering, inloggningsmetod, TLS, anslutningstid och bytes. Uppdateras varje sekund.
  import { onMount } from "svelte";
  import Modal from "../Modal.svelte";
  import { sshApi, type ConnInfo } from "../../lib/api-ssh";

  let { id, onclose }: { id: number; onclose: () => void } = $props();
  let info = $state<ConnInfo | null>(null);
  let error = $state("");

  async function load() {
    try {
      info = await sshApi.connInfo(id);
      error = "";
    } catch (e) {
      error = String(e);
    }
  }

  onMount(() => {
    load();
    const t = setInterval(load, 1000);
    return () => clearInterval(t);
  });

  function bytes(n: number) {
    if (n < 1024) return `${n} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${(n / 1024 / 1024).toFixed(1)} MB`;
  }

  function elapsed(s: number | null) {
    if (s === null) return "–";
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    return `${h}:${String(m).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
  }

  const rows = $derived(
    info
      ? ([
          ["Protokoll", info.protocol, "protocol"],
          ["Server", info.remoteAddress, "address"],
          ["Status", info.connected ? "Ansluten" : "Frånkopplad", "state"],
          ["Serverns version", info.serverIdent, "ident"],
          ["Nyckelutbyte", info.kex, "kex"],
          ["Värdnyckel", info.hostKeyAlgorithm, "hostkey"],
          ["Fingeravtryck", info.hostKeyFingerprint, "fingerprint"],
          ["Chiffer", info.cipher, "cipher"],
          ["MAC (klient → server)", info.macClient, "mac"],
          ["MAC (server → klient)", info.macServer, "mac-server"],
          ["Komprimering", info.compression, "compression"],
          ["Inloggning", info.authMethod, "auth"],
          ["TLS", info.tlsVersion && `${info.tlsVersion} ${info.tlsCipher ?? ""}`, "tls"],
          ["Certifikat (SHA-256)", info.certificateFingerprint, "certificate"],
          ["Terminal", `${info.terminalType} ${info.cols}×${info.rows}`, "terminal"],
          ["Ansluten i", elapsed(info.connectedSeconds), "elapsed"],
          ["Skickat", bytes(info.bytesSent), "sent"],
          ["Mottaget", bytes(info.bytesReceived), "received"],
        ] as [string, string | null, string][]).filter(([, v]) => v)
      : [],
  );
</script>

<Modal title="Sessionsinformation" subtitle={info?.title ?? ""} width={560} {onclose}>
  {#if error}<p class="error">{error}</p>{/if}
  <dl class="kv" data-testid="conn-info">
    {#each rows as [label, value, key] (key)}
      <dt>{label}</dt>
      <dd class="mono" data-testid="conn-info-{key}" data-bytes={key === "sent" ? info?.bytesSent : key === "received" ? info?.bytesReceived : undefined}>{value}</dd>
    {/each}
  </dl>
  {#snippet footer()}
    <button class="btn primary" onclick={onclose} data-testid="conn-info-close">Stäng</button>
  {/snippet}
</Modal>

<style>
  .kv {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 6px 16px;
    margin: 0;
  }
  dt {
    color: var(--text-muted);
  }
  dd {
    margin: 0;
    word-break: break-all;
  }
  .error {
    color: var(--danger);
  }
</style>
