<script lang="ts">
  // Dialoger för trädets anslutningsåtgärder: tillfällig inloggning ("Anslut som → Anpassad",
  // UsernamePwdDialog), meddelande till alla (SendMessageDialog), bekräftelser för Administration,
  // anslutningshistoriken per objekt (historikpanel), utcheckning (ConnectionCheckOutDialog),
  // val av inloggningsuppgift (BrowseNavigationObjectsDialog), "Anslut med flera alternativ"
  // (ConnectMultipleOptions), sessionsvyn (Log off, Send message, Shadow), "Show Session Info"
  // (SessionInfoDialog), synkinställningar på en synkmapp (CSV/AD/VMware/Hyper-V i miljöns
  // format), en ny synkmapp med roll, mappens roller och lösenordet för AD-synkens inloggningsuppgift.
  import Modal from "./Modal.svelte";
  import NodeIcon from "./NodeIcon.svelte";
  import { data } from "../lib/data.svelte";
  import { app } from "../lib/state.svelte";
  import { dataApi, type ConnectAs, type MultiProfile, type MultipleOptions } from "../lib/api-data";
  import type { TreeNode } from "../lib/api";

  const d = $derived(data.treeDialog);
  let first = $state("");
  let second = $state("");
  let flag = $state(false);
  let lastKind: string | null = null;

  // "Anslut med flera alternativ": kryssrutor och värden.
  let mo = $state({ protocol: false, protocolValue: "Rdp", connectAs: false, credential: "", place: false, placeValue: 2, console: false, viaIp: false, saveAs: false, profile: "" });
  let profiles = $state<MultiProfile[]>([]);
  let protocols = $state<{ value: string; label: string }[]>([]);
  let credentials = $state<{ id: string; name: string; folder: string }[]>([]);
  // Bläddra: vald inloggningsuppgift och utfällda mappar.
  let picked = $state<string | null>(null);
  let open = $state<Record<string, boolean>>({});
  // Synkinställningar (CsvProperties/ActiveDirectoryProperties).
  const RS_DEFAULT = {
    kind: "csv",
    sourceFile: "",
    delimiter: ";",
    deleteOption: 0,
    importOnly: false,
    messageImport: false,
    syncType: 0,
    ou: "",
    excludeOu: "",
    credentialsId: "",
    useSsl: false,
    protocol: "Rdp",
    includeStructure: true,
    syncDeactivatedObjects: true,
    syncOnlyOsType: 0,
    nameMapping: 0,
    flatSync: false,
    noDescription: false,
    noDestination: false,
    createRootNode: false,
    ignoreDestination: false,
    custom: ["", "", ""] as [string, string, string],
    host: "",
    vmSyncType: 0,
  };
  let rs = $state({ ...RS_DEFAULT, custom: [...RS_DEFAULT.custom] as [string, string, string] });
  let newName = $state("");
  let addRole = $state("csv");
  const DELETE_CODES = { delete: 0, showIcon: 1, nothing: 2 } as const;
  const ROLE_KINDS = [
    { kind: "ad", label: "Active Directory" },
    { kind: "csv", label: "CSV-fil" },
    { kind: "vmware", label: "VMware" },
    { kind: "hyperV", label: "Hyper-V" },
  ];

  function loadRocketSync(s: import("../lib/api-data").RocketSync) {
    Object.assign(rs, { ...RS_DEFAULT, custom: [...RS_DEFAULT.custom] });
    rs.kind = s.kind;
    rs.deleteOption = DELETE_CODES[s.deleteOption] ?? 0;
    loadMultiOptions(null);
    if (s.kind === "csv") {
      rs.sourceFile = s.sourceFile;
      rs.delimiter = s.delimiter === "\t" ? "\\t" : s.delimiter;
      rs.importOnly = s.importOnly;
      rs.messageImport = s.messageImport;
    } else if (s.kind === "ad") {
      rs.ou = s.ou;
      rs.excludeOu = s.excludeOu;
      rs.credentialsId = s.credentialsId ?? "";
      rs.useSsl = s.useSsl;
      rs.protocol = s.protocol;
      rs.includeStructure = s.includeStructure;
      rs.syncDeactivatedObjects = s.syncDeactivatedObjects;
      rs.syncOnlyOsType = s.syncOnlyOsType;
      rs.syncType = s.syncType;
      // Grupperna står på var sin rad i blocket (Environment.NewLine).
      rs.ou = s.syncType === 1 ? s.ou.replace(/\r\n/g, "\n") : s.ou;
      rs.nameMapping = s.nameMapping;
      rs.flatSync = s.flatSync;
      rs.noDescription = s.noDescription;
      rs.noDestination = s.noDestination;
      rs.createRootNode = s.createRootNode;
      rs.ignoreDestination = s.ignoreDestination;
      rs.custom = [...s.custom] as [string, string, string];
    } else if (s.kind === "vmware") {
      rs.host = s.host;
      rs.credentialsId = s.credId ?? "";
      rs.vmSyncType = s.syncType;
      rs.flatSync = s.flatSync;
    } else {
      rs.host = s.host;
      rs.credentialsId = s.credId ?? "";
      rs.ignoreDestination = s.ignoreDestination;
      rs.flatSync = s.flatSync;
    }
  }

  /** Formuläret som miljöns block för rollen `rs.kind`. */
  function syncForm(): import("../lib/api-data").RocketSyncForm {
    const del = Number(rs.deleteOption);
    const cred = rs.credentialsId || null;
    switch (rs.kind) {
      case "csv":
        return { kind: "csv", sourceFile: rs.sourceFile, delimiter: rs.delimiter, deleteOption: del, importOnly: rs.importOnly, messageImport: rs.messageImport };
      case "ad":
        return {
          kind: "ad",
          syncType: Number(rs.syncType),
          ou: rs.ou,
          excludeOu: rs.excludeOu,
          credentialsId: cred,
          useSsl: rs.useSsl,
          protocol: rs.protocol,
          includeStructure: rs.includeStructure,
          syncDeactivatedObjects: rs.syncDeactivatedObjects,
          deleteOption: del,
          syncOnlyOsType: Number(rs.syncOnlyOsType),
          nameMapping: Number(rs.nameMapping),
          flatSync: rs.flatSync,
          noDescription: rs.noDescription,
          noDestination: rs.noDestination,
          createRootNode: rs.createRootNode,
          ignoreDestination: rs.ignoreDestination,
          custom: rs.custom,
        };
      case "vmware":
        return { kind: "vmware", host: rs.host, credId: cred, syncType: Number(rs.vmSyncType), deleteOption: del, flatSync: rs.flatSync };
      default:
        return { kind: "hyperV", host: rs.host, credId: cred, deleteOption: del, ignoreDestination: rs.ignoreDestination, flatSync: rs.flatSync };
    }
  }

  $effect(() => {
    const k = d ? d.kind + ("title" in d ? d.title : "") : null;
    if (k !== lastKind) {
      first = d?.kind === "message" || d?.kind === "session-message" ? "Remotish" : "";
      second = "";
      flag = false;
      picked = null;
      lastKind = k;
      newName = "";
      if (d?.kind === "multi-options") loadMultiOptions(d.ids[0]);
      if (d?.kind === "rocket-sync") loadRocketSync(d.info.sync);
    }
  });

  async function loadMultiOptions(id: string | null) {
    const [p, o, c] = await Promise.all([dataApi.multiOptionsProfiles().catch(() => []), dataApi.editorOptions().catch(() => null), id ? dataApi.connectAsOptions(id).catch(() => null) : Promise.resolve(null)]);
    profiles = p;
    protocols = o?.protocols ?? [];
    credentials = c?.credentials ?? (id ? [] : credentialList());
  }

  /** Alla läsbara inloggningsuppgifter i trädet (för AD-synkens CredentialsId). */
  function credentialList(): { id: string; name: string; folder: string }[] {
    const out: { id: string; name: string; folder: string }[] = [];
    const walk = (n: TreeNode, folder: string) => {
      if (n.kind === "credential" && (n.rights.read || n.private)) out.push({ id: n.id, name: n.text, folder });
      n.children.forEach((c) => walk(c, n.parentId === "00000000-0000-0000-0000-000000000000" ? "" : n.kind.startsWith("folder") ? n.text : folder));
    };
    const root = app.tree.find((r) => r.kind === "folder-credentials");
    if (root) walk(root, "");
    return out;
  }

  function loadProfile(index: string) {
    const p = index === "" ? undefined : profiles[Number(index)];
    if (!p) return;
    const o = p.options;
    mo.protocol = !!o.protocol;
    mo.protocolValue = o.protocol ?? mo.protocolValue;
    mo.connectAs = !!o.connectAs;
    mo.credential = o.connectAs?.kind === "credential" ? o.connectAs.id : "";
    mo.place = o.place !== null;
    mo.placeValue = o.place ?? 2;
    mo.console = o.console;
    mo.viaIp = o.viaIp;
  }

  async function deleteProfile() {
    if (!mo.profile) return;
    profiles = (await app.run(() => dataApi.multiOptionsProfileDelete(Number(mo.profile)))) ?? profiles;
    mo.profile = "";
  }

  function close() {
    const cur = data.treeDialog;
    data.treeDialog = null;
    if (cur?.kind === "confirm") cur.cancel?.();
  }

  async function submit(e: Event) {
    e.preventDefault();
    const cur = data.treeDialog;
    if (!cur) return;
    if (cur.kind === "login") {
      if (!first.trim()) return;
      data.treeDialog = null;
      cur.submit(first.trim(), second);
    } else if (cur.kind === "message") {
      if (!second.trim()) return;
      data.treeDialog = null;
      data.admin(cur.ids, "sendMessageAll", first.trim() || "Remotish", second);
    } else if (cur.kind === "confirm") {
      data.treeDialog = null;
      cur.run();
    } else if (cur.kind === "checkout") {
      if (cur.info.requireComment && !second.trim()) return;
      data.treeDialog = null;
      await data.checkApply(cur.id, second.trim(), flag);
    } else if (cur.kind === "browse") {
      if (!picked) return;
      data.treeDialog = null;
      cur.run({ kind: "credential", id: picked });
    } else if (cur.kind === "multi-options") {
      const ca: ConnectAs | null = mo.connectAs ? (mo.credential ? { kind: "credential", id: mo.credential } : { kind: "none" }) : null;
      const options: MultipleOptions = {
        protocol: mo.protocol ? mo.protocolValue : null,
        connectAs: ca,
        place: mo.place ? Number(mo.placeValue) : null,
        console: mo.console,
        viaIp: mo.viaIp,
      };
      const save = mo.saveAs && first.trim() ? first.trim() : null;
      data.treeDialog = null;
      const reqs = await app.run(() => dataApi.connectMultipleOptions(cur.ids, options, save));
      if (reqs?.length) app.queuePasswords(reqs);
    } else if (cur.kind === "rocket-sync") {
      const form = syncForm();
      if (cur.parent) {
        const name = newName.trim();
        if (!name) return;
        const id = await app.run(() => dataApi.rocketSyncFolderCreate(cur.parent!, name, form));
        if (id !== undefined) {
          data.treeDialog = null;
          await app.refreshTree();
          app.expanded[cur.parent] = true;
          app.toast(`Synkmappen ”${name}” skapades`, "success");
        }
        return;
      }
      const ok = await app.run(() => dataApi.rocketSyncSet(cur.id, form));
      if (ok !== undefined) {
        data.treeDialog = null;
        app.toast("Synkinställningarna sparades", "success");
      }
    } else if (cur.kind === "sync-password") {
      if (!second) return;
      data.treeDialog = null;
      const n = app.find(cur.id);
      if (n) await data.syncNow(n, second);
    } else if (cur.kind === "session-message") {
      if (!second.trim()) return;
      data.treeDialog = null;
      await data.sessionMessage(cur.id, cur.session, first.trim() || "Remotish", second);
    } else data.treeDialog = null;
  }

  const fmt = (t: string) => {
    const d = new Date(t);
    return isNaN(d.getTime()) ? t : d.toLocaleString("sv-SE");
  };

  /** Inloggningsuppgifterna i Credentials (mappar och uppgifter med läsrätt eller privata). */
  const credRoot = $derived(app.tree.find((r) => r.kind === "folder-credentials") ?? null);
  const usable = (n: TreeNode) => n.kind === "credential" && (n.rights.read || n.private);
  const hasCred = (n: TreeNode): boolean => usable(n) || n.children.some(hasCred);

  const okLabel = $derived.by(() => {
    if (!d) return "OK";
    switch (d.kind) {
      case "login":
      case "multi-options":
        return "Anslut";
      case "message":
      case "session-message":
        return "Skicka";
      case "confirm":
        return d.confirm;
      case "checkout":
        return "Checka ut";
      case "browse":
        return "Välj";
      case "rocket-sync":
        return d.parent ? "Skapa" : "Spara";
      case "sync-password":
        return "Synka";
      default:
        return "Stäng";
    }
  });
  const okDisabled = $derived(
    (d?.kind === "checkout" && d.info.requireComment && !second.trim()) || (d?.kind === "browse" && !picked) || (d?.kind === "rocket-sync" && !!d.parent && !newName.trim()),
  );
</script>

{#snippet credTree(nodes: TreeNode[], depth: number)}
  {#each nodes.filter(hasCred) as n (n.id)}
    {#if n.kind === "credential"}
      <button type="button" class="pick" class:on={picked === n.id} style:padding-left="{8 + depth * 14}px" data-testid="browse-item" data-id={n.id}
        onclick={() => (picked = n.id)} ondblclick={() => ((picked = n.id), submit(new Event("submit")))}>
        <NodeIcon kind={n.kind} size={14} /> {n.text}
      </button>
    {:else}
      <button type="button" class="pick folder" style:padding-left="{8 + depth * 14}px" data-testid="browse-folder" onclick={() => (open[n.id] = !(open[n.id] ?? depth === 0))}>
        <NodeIcon kind={n.kind} size={14} open={open[n.id] ?? depth === 0} /> {depth === 0 ? "Inloggningsuppgifter" : n.text}
      </button>
      {#if open[n.id] ?? depth === 0}{@render credTree(n.children, depth + 1)}{/if}
    {/if}
  {/each}
{/snippet}

{#if d}
  <Modal title={d.kind === "message" ? "Skicka meddelande till alla" : d.title} onclose={close} width={d.kind === "history" || d.kind === "sessions" ? 720 : 440}>
    <form id="tree-dialog" onsubmit={submit} data-testid="tree-dialog" data-kind={d.kind}>
      {#if d.kind === "login"}
        <label class="field">Användare <input bind:value={first} autocomplete="off" placeholder="domän\användare" data-testid="login-username" /></label>
        <label class="field">Lösenord <input type="password" bind:value={second} autocomplete="off" data-testid="login-password" /></label>
        <p class="muted">Lösenordet används bara för den här anslutningen och sparas inte.</p>
      {:else if d.kind === "message" || d.kind === "session-message"}
        <label class="field">Rubrik <input bind:value={first} data-testid="message-title" /></label>
        <label class="field">Meddelande <textarea rows="4" bind:value={second} data-testid="message-text"></textarea></label>
      {:else if d.kind === "confirm"}
        <p data-testid="confirm-message">{d.message}</p>
      {:else if d.kind === "checkout"}
        <label class="field">Ägare <input value={d.info.owner} readonly data-testid="checkout-owner" /></label>
        <label class="field">Start <input value={fmt(d.info.start)} readonly /></label>
        <label class="field">Anledning{#if d.info.requireComment} (krävs){/if} <textarea rows="3" bind:value={second} data-testid="checkout-comment"></textarea></label>
        <label class="check"><input type="checkbox" bind:checked={flag} data-testid="checkout-auto" /> Checka in automatiskt vid nästa frånkoppling</label>
      {:else if d.kind === "browse"}
        <div class="tree" data-testid="browse-tree">
          {#if credRoot}{@render credTree([credRoot], 0)}{/if}
        </div>
      {:else if d.kind === "multi-options"}
        <p class="muted" data-testid="multi-names">{d.names}</p>
        {#if profiles.length}
          <div class="row">
            <label class="field grow">Läs in värden från
              <select bind:value={mo.profile} onchange={() => loadProfile(mo.profile)} data-testid="multi-profile">
                <option value="">–</option>
                {#each profiles as p, i (i)}<option value={String(i)}>{p.name}</option>{/each}
              </select>
            </label>
            <button class="btn" type="button" disabled={!mo.profile} onclick={deleteProfile} data-testid="multi-profile-delete">Ta bort</button>
          </div>
        {/if}
        <label class="check"><input type="checkbox" bind:checked={mo.protocol} data-testid="multi-protocol" /> Anslut med protokoll
          <select bind:value={mo.protocolValue} onchange={() => (mo.protocol = true)} data-testid="multi-protocol-value">
            {#each protocols as p (p.value)}<option value={p.value}>{p.label}</option>{/each}
          </select>
        </label>
        <label class="check"><input type="checkbox" bind:checked={mo.connectAs} data-testid="multi-connect-as" /> Anslut som
          <select bind:value={mo.credential} onchange={() => (mo.connectAs = true)} data-testid="multi-credential">
            <option value="">Ingen</option>
            {#each credentials as c (c.id)}<option value={c.id}>{c.folder ? `${c.folder} / ${c.name}` : c.name}</option>{/each}
          </select>
        </label>
        <label class="check"><input type="checkbox" bind:checked={mo.place} data-testid="multi-place" /> Anslut i
          <select bind:value={mo.placeValue} onchange={() => (mo.place = true)} data-testid="multi-place-value">
            <option value={0}>Helskärm</option>
            <option value={1}>Eget fönster</option>
            <option value={2}>Flik</option>
          </select>
        </label>
        <label class="check"><input type="checkbox" bind:checked={mo.console} data-testid="multi-console" /> Anslut till konsolen</label>
        <label class="check"><input type="checkbox" bind:checked={mo.viaIp} data-testid="multi-via-ip" /> Anslut via IP-adress</label>
        <label class="check"><input type="checkbox" bind:checked={mo.saveAs} disabled={!first.trim()} data-testid="multi-save" /> Spara som
          <input bind:value={first} oninput={() => (mo.saveAs = !!first.trim())} placeholder="profilnamn" data-testid="multi-save-name" />
        </label>
      {:else if d.kind === "sessions"}
        {#if d.sessions.length}
          <div class="table" data-testid="session-rows">
            <table>
              <thead><tr><th>Session</th><th>Id</th><th></th></tr></thead>
              <tbody>
                {#each d.sessions as s (s.id)}
                  <tr data-testid="session-row">
                    <td>{s.text}</td><td>{s.id}</td>
                    <td class="actions">
                      <button class="btn" type="button" onclick={() => data.sessionLogoff(d.id, s.id)}>Logga ut</button>
                      <button class="btn" type="button" onclick={() => (data.treeDialog = { kind: "session-message", title: `Skicka meddelande – ${s.user}`, id: d.id, session: s.id })}>Meddelande…</button>
                      <button class="btn" type="button" onclick={() => data.sessionShadow(d.id, s.id)}>Skugga</button>
                    </td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        {:else}
          <p class="muted" data-testid="sessions-empty">Inga sessioner på servern.</p>
        {/if}
      {:else if d.kind === "session-info"}
        <pre class="session-info" data-testid="session-info">{d.text}</pre>
      {:else if d.kind === "rocket-sync"}
        {@const s = d.info.sync}
        {#if d.parent}
          <label class="field">Namn <input bind:value={newName} data-testid="rocket-sync-name" /></label>
          <label class="field">Roll
            <select bind:value={rs.kind} data-testid="rocket-sync-role">
              {#each ROLE_KINDS as r (r.kind)}<option value={r.kind}>{r.label}</option>{/each}
            </select>
          </label>
        {:else}
          <p class="muted">
            {s.kind === "csv" ? "CSV-synk (Sync_Csv)" : s.kind === "ad" ? "Active Directory-synk (Sync_ActiveDirectory)" : s.kind === "vmware" ? "VMware-synk" : "Hyper-V-synk"}{s.lastSync ? ` · senast synkad ${fmt(s.lastSync)}` : ""}
          </p>
        {/if}
        <span hidden data-testid="rocket-sync-kind" data-kind={rs.kind}></span>
        {#if d.info.requires && !d.parent}
          <p class="form-error" role="alert" data-testid="rocket-sync-requires">{d.info.requires}</p>
        {/if}
        {#if rs.kind === "csv"}
          <label class="field">CSV-fil <input bind:value={rs.sourceFile} data-testid="rocket-sync-file" /></label>
          <label class="field">Avgränsare <input bind:value={rs.delimiter} maxlength="2" data-testid="rocket-sync-delimiter" /></label>
        {:else if rs.kind === "ad"}
          <label class="field">Synktyp
            <select bind:value={rs.syncType} data-testid="rocket-sync-ad-type"><option value={0}>OU</option><option value={1}>Grupp</option><option value={2}>Fråga</option></select>
          </label>
          {#if Number(rs.syncType) === 1}
            <label class="field">Grupper (DN, en per rad) <textarea rows="3" bind:value={rs.ou} data-testid="rocket-sync-ou"></textarea></label>
          {:else}
            <label class="field">{Number(rs.syncType) === 2 ? "Fråga" : "OU (flera med ||)"} <input bind:value={rs.ou} data-testid="rocket-sync-ou" /></label>
          {/if}
          {#if Number(rs.syncType) === 2}<p class="muted" data-testid="rocket-sync-query-note">Synken söker inte med frågan: källan blir tom, så mappens objekt tas bort, markeras eller lämnas enligt valet nedan.</p>{/if}
          <label class="field">Undantagna OU:er (||) <input bind:value={rs.excludeOu} /></label>
          <label class="field">Inloggningsuppgift
            <select bind:value={rs.credentialsId} data-testid="rocket-sync-credential">
              <option value="">Den inloggades Windows-identitet</option>
              {#each credentials as c (c.id)}<option value={c.id}>{c.folder ? `${c.folder} / ${c.name}` : c.name}</option>{/each}
            </select>
          </label>
          <label class="field">Protokoll för nya
            <select bind:value={rs.protocol}>{#each protocols as p (p.value)}<option value={p.value}>{p.label}</option>{/each}</select>
          </label>
          <label class="field">Namn och mål
            <select bind:value={rs.nameMapping} data-testid="rocket-sync-name-mapping">
              <option value={0}>Namn / namn</option><option value={1}>Namn / FQDN</option><option value={2}>FQDN / FQDN</option><option value={3}>Namn (beskrivning) / namn</option><option value={4}>Namn (beskrivning) / FQDN</option>
            </select>
          </label>
          <label class="check"><input type="checkbox" bind:checked={rs.useSsl} /> LDAPS (port 636)</label>
          <label class="check"><input type="checkbox" bind:checked={rs.includeStructure} data-testid="rocket-sync-structure" /> Undermappar (OU-strukturen)</label>
          <label class="check"><input type="checkbox" bind:checked={rs.flatSync} /> Platt (undermapparnas datorer direkt i mappen)</label>
          <label class="check"><input type="checkbox" bind:checked={rs.createRootNode} /> Flera OU:er: en mapp per OU</label>
          <label class="check"><input type="checkbox" bind:checked={rs.syncDeactivatedObjects} /> Ta med inaktiverade datorkonton</label>
          <label class="check"><input type="checkbox" bind:checked={rs.noDescription} /> Uppdatera inte beskrivningen</label>
          <label class="check"><input type="checkbox" bind:checked={rs.noDestination} /> Uppdatera inte målet</label>
          <label class="check"><input type="checkbox" bind:checked={rs.ignoreDestination} /> Ignorera var objekten ligger</label>
          <label class="field">Datorer
            <select bind:value={rs.syncOnlyOsType}><option value={0}>Alla</option><option value={1}>Servrar</option><option value={2}>Klienter</option></select>
          </label>
          <div class="row">
            {#each [0, 1, 2] as i (i)}<label class="field grow">Custom{i + 1} (attribut) <input bind:value={rs.custom[i]} /></label>{/each}
          </div>
        {:else}
          <label class="field">{rs.kind === "vmware" ? "vCenter/ESXi" : "Hyper-V-värd"} <input bind:value={rs.host} data-testid="rocket-sync-host" /></label>
          <label class="field">Inloggningsuppgift
            <select bind:value={rs.credentialsId} data-testid="rocket-sync-credential">
              <option value="">Ingen</option>
              {#each credentials as c (c.id)}<option value={c.id}>{c.folder ? `${c.folder} / ${c.name}` : c.name}</option>{/each}
            </select>
          </label>
          {#if rs.kind === "vmware"}
            <label class="field">Vy <select bind:value={rs.vmSyncType}><option value={0}>Värdar och kluster</option><option value={1}>VM:ar och mallar</option></select></label>
          {:else}
            <label class="check"><input type="checkbox" bind:checked={rs.ignoreDestination} /> Ignorera var objekten ligger</label>
          {/if}
          <label class="check"><input type="checkbox" bind:checked={rs.flatSync} /> Platt</label>
        {/if}
        <label class="field">Objekt som inte längre finns i källan
          <select bind:value={rs.deleteOption} data-testid="rocket-sync-delete">
            <option value={0}>Ta bort</option><option value={1}>Markera som borttagna</option><option value={2}>Behåll</option>
          </select>
        </label>
      {:else if d.kind === "roles"}
        {#if d.roles.length}
          <ul class="roles" data-testid="role-list">
            {#each d.roles as r (r.id)}
              <li data-testid="role-row" data-kind={r.kind} data-id={r.id}>
                <span>{r.name}{r.rocketName ? ` (${r.rocketName})` : ""}</span>
                <button class="btn" type="button" onclick={() => data.roleRemove(d.id, r.id)} data-testid="role-remove">Ta bort</button>
              </li>
            {/each}
          </ul>
        {:else}
          <p class="muted" data-testid="roles-empty">Mappen har inga roller.</p>
        {/if}
        <div class="row">
          <label class="field grow">Lägg till roll
            <select bind:value={addRole} data-testid="role-add-kind">
              {#each ROLE_KINDS as r (r.kind)}<option value={r.kind}>{r.label}</option>{/each}
            </select>
          </label>
          <button class="btn" type="button" onclick={() => data.roleAdd(d.id, addRole)} data-testid="role-add">Lägg till</button>
        </div>
        <p class="muted">Rollen får standardinställningar; ändra dem med ”Synkinställningar…”. Tas rollen bort försvinner även dess inställningar.</p>
      {:else if d.kind === "sync-password"}
        <p>{d.text}</p>
        <label class="field">Lösenord <input type="password" bind:value={second} autocomplete="off" data-testid="sync-password" /></label>
      {:else if d.kind === "history"}
        {#if d.rows.length}
          <div class="table" data-testid="history-rows">
            <table>
              <thead><tr><th>Tid</th><th>Objekt</th><th>Användare</th><th>Dator</th><th>Detaljer</th></tr></thead>
              <tbody>
                {#each d.rows as r (r.id)}
                  <tr data-testid="history-row"><td>{fmt(r.timestamp)}</td><td>{r.itemName}</td><td>{r.username}</td><td>{r.computer}</td><td>{r.details}</td></tr>
                {/each}
              </tbody>
            </table>
          </div>
        {:else}
          <p class="muted" data-testid="history-empty">Ingen historik för objektet.</p>
        {/if}
      {/if}
    </form>
    {#snippet footer()}
      {#if d.kind !== "history" && d.kind !== "sessions" && d.kind !== "session-info"}<button class="btn" type="button" onclick={close}>Avbryt</button>{/if}
      <button class="btn primary" class:danger={d.kind === "confirm"} type="submit" form="tree-dialog" disabled={okDisabled} data-testid="tree-dialog-ok">{okLabel}</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .session-info {
    font-family: var(--font-mono, monospace);
    font-size: var(--text-sm);
    white-space: pre-wrap;
    max-height: 60vh;
    overflow: auto;
    margin: 0;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-bottom: 10px;
    font-size: var(--text-sm);
  }
  .field input,
  .field textarea,
  .field select,
  .check select,
  .check input:not([type="checkbox"]) {
    font: inherit;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    background: var(--bg-sunken);
    color: var(--text);
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 8px;
    font-size: var(--text-sm);
  }
  .check select,
  .check input:not([type="checkbox"]) {
    margin-left: auto;
    min-width: 180px;
  }
  .row {
    display: flex;
    align-items: flex-end;
    gap: 8px;
  }
  .grow {
    flex: 1;
  }
  .muted {
    color: var(--text-faint);
    font-size: var(--text-xs);
  }
  .tree {
    max-height: 50vh;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    padding: 4px 0;
  }
  .pick {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    height: 26px;
    border: 0;
    background: none;
    color: var(--text);
    font: inherit;
    font-size: var(--text-sm);
    text-align: left;
    cursor: default;
  }
  .pick:hover {
    background: var(--surface-hover);
  }
  .pick.on {
    background: var(--accent-soft);
  }
  .table {
    max-height: 50vh;
    overflow: auto;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--text-xs);
  }
  th,
  td {
    text-align: left;
    padding: 4px 6px;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
  }
  .actions {
    display: flex;
    gap: 4px;
  }
  .roles {
    list-style: none;
    margin: 0 0 10px;
    padding: 0;
  }
  .roles li {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 4px 0;
    border-bottom: 1px solid var(--border);
    font-size: var(--text-sm);
  }
</style>
