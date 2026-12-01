<script lang="ts">
  // Redigera flera objekt samtidigt ("Multi-Edit"): varje fält har en kryssruta och bara
  // ikryssade fält skrivs i alla markerade objekt. Fälten är de som miljöformatet märker med
  // "MultiEdit:<fält>" och som Remotish har; namnet går inte att ändra här.
  // Med `children` väljs först vilka underobjekt i de markerade mapparna som ska redigeras
  // ("MultiEdit Childs").
  import { onMount } from "svelte";
  import { SlidersHorizontal, TriangleAlert, ListTree } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import { dataApi, type EditorOptions, type MultiEditInfo, type MultiUsage, type Section } from "../../lib/api-data";
  import { errorText } from "../../lib/api";
  import { data } from "../../lib/data.svelte";
  import { app } from "../../lib/state.svelte";

  let { ids, children = false }: { ids: string[]; children?: boolean } = $props();

  type Field = { tag: string; label: string; type: "text" | "number" | "bool" | "password" | "protocol" | "credential" | "app" | "location"; hint?: string };
  type Group = { title: string; fields: Field[] };

  const GROUPS: Group[] = [
    {
      title: "Allmänt",
      fields: [
        { tag: "BaseDescription", label: "Beskrivning", type: "text" },
        { tag: "BaseProtocol", label: "Protokoll", type: "protocol" },
        { tag: "BaseDestination", label: "Mål (värd)", type: "text", hint: "%Destination% = objektets nuvarande värd, %Text% = objektets namn" },
        { tag: "Port", label: "Port", type: "number", hint: "Tomt = protokollets standardport" },
        { tag: "BaseUrl", label: "URL", type: "text" },
        { tag: "BaseIPAddress", label: "IP-adress", type: "text" },
        { tag: "BaseMACAddress", label: "MAC-adress", type: "text" },
        { tag: "Custom1", label: "Eget fält 1", type: "text" },
        { tag: "Custom2", label: "Eget fält 2", type: "text" },
        { tag: "Custom3", label: "Eget fält 3", type: "text" },
      ],
    },
    {
      title: "Inloggning",
      fields: [
        { tag: "AssignedCredentialsId", label: "Inloggningsuppgift", type: "credential" },
        { tag: "CredUsername", label: "Användare", type: "text" },
        { tag: "CredDomain", label: "Domän", type: "text" },
        { tag: "CredPassword", label: "Lösenord", type: "password", hint: "Tomt = inget sparat lösenord" },
        { tag: "CredPromptPassword", label: "Fråga alltid efter lösenord", type: "bool" },
      ],
    },
    {
      title: "Program före och efter",
      fields: [
        { tag: "BasePreStartAppId", label: "Program före anslutning", type: "app" },
        { tag: "BasePostStartAppId", label: "Program efter anslutning", type: "app" },
      ],
    },
    {
      title: "Fjärrskrivbord och visning",
      fields: [
        { tag: "DisplayLocation", label: "Visas i", type: "location" },
        { tag: "DisplayWidth", label: "Bredd", type: "number" },
        { tag: "DisplayHeight", label: "Höjd", type: "number" },
        { tag: "RdpMultiMonitor", label: "Alla bildskärmar", type: "bool" },
        { tag: "RdpConnectConsole", label: "Konsolsession (admin)", type: "bool" },
        { tag: "RdpClipboard", label: "Dela urklipp", type: "bool" },
        { tag: "RdpLocalDrives", label: "Dela lokala enheter", type: "bool" },
        { tag: "RdpPrinter", label: "Dela skrivare", type: "bool" },
        { tag: "RdpGatewayServer", label: "RD-gateway", type: "text" },
        { tag: "RdpColorDepth", label: "Färgdjup (bitar)", type: "number" },
      ],
    },
    {
      title: "FreeRDP",
      fields: [
        { tag: "FreeRdpPort", label: "Port", type: "number" },
        { tag: "FreeRdpConsole", label: "Konsolsession (admin)", type: "bool" },
        { tag: "FreeRdpMultiMonitor", label: "Alla bildskärmar", type: "bool" },
        { tag: "FreeRdpClipboard", label: "Dela urklipp", type: "bool" },
        { tag: "FreeRdpLocalDrives", label: "Dela lokala enheter", type: "bool" },
        { tag: "FreeRdpPrinter", label: "Dela skrivare", type: "bool" },
        { tag: "FreeRdpGatewayServername", label: "RD-gateway", type: "text" },
        { tag: "FreeRdpColorDepth", label: "Färgdjup (bitar)", type: "number" },
      ],
    },
    {
      title: "SSH",
      fields: [
        { tag: "OpenSSHKeyFile", label: "Nyckelfil", type: "text" },
        { tag: "SshLogfile", label: "Loggfil", type: "text" },
      ],
    },
    {
      title: "Program",
      fields: [
        { tag: "ExtAppFilename", label: "Program (.exe)", type: "text" },
        { tag: "ExtAppArguments", label: "Argument", type: "text" },
        { tag: "ExtAppWorkingDir", label: "Arbetskatalog", type: "text" },
        { tag: "ExtAppStdIn", label: "Standard in", type: "text" },
        { tag: "ExtAppTitle", label: "Fönstertitel", type: "text" },
        { tag: "ExtAppWaitForExit", label: "Vänta tills programmet avslutats", type: "bool" },
        { tag: "ExtAppMaxWaitForExit", label: "Längsta väntetid (s)", type: "number" },
        { tag: "ExtAppShell", label: "Starta via skalet", type: "bool" },
        { tag: "ExtAppIntegrate", label: "Försök bädda in fönstret", type: "bool" },
        { tag: "ExtAppMinIntegrate", label: "Minsta väntetid inbäddning (s)", type: "number" },
        { tag: "ExtAppMaxIntegrate", label: "Längsta väntetid inbäddning (s)", type: "number" },
      ],
    },
  ];

  const KIND_LABEL = { connection: "anslutningar", credential: "inloggningsuppgifter", application: "program", folder: "mappar" };
  const FILTERS = [
    { value: "connections", label: "Bara anslutningar" },
    { value: "credentials", label: "Bara inloggningsuppgifter" },
    { value: "applications", label: "Bara program" },
    { value: "folders", label: "Bara mappar" },
  ];

  let targets = $state<string[]>((() => (children ? [] : [...ids]))());
  let filter = $state("connections");
  let info = $state<MultiEditInfo | null>(null);
  let options = $state<EditorOptions | null>(null);
  let checked = $state<Record<string, boolean>>({});
  let values = $state<Record<string, unknown>>({});
  let error = $state("");
  let busy = $state(false);

  // "Set Usage", "Set Usage for all users", "Remove Default/Personal Properties" per del.
  const SECTIONS: { sec: Section; label: string }[] = [
    { sec: "credentials", label: "Inloggning" },
    { sec: "protocol", label: "Protokollinställningar" },
    { sec: "apps", label: "Program före/efter" },
  ];
  let setUsage = $state<Record<string, number | null>>({});
  let forAll = $state<Record<string, number | null>>({});
  let rmDefault = $state<Record<string, boolean>>({});
  let rmPersonal = $state<Record<string, boolean>>({});
  function usageOps(): MultiUsage {
    const on = (r: Record<string, number | null>) => SECTIONS.filter((x) => r[x.sec] !== null && r[x.sec] !== undefined).map((x) => [x.sec, r[x.sec] as number] as [Section, number]);
    return {
      removeDefault: SECTIONS.filter((x) => rmDefault[x.sec]).map((x) => x.sec),
      removePersonal: SECTIONS.filter((x) => rmPersonal[x.sec]).map((x) => x.sec),
      setUsage: on(setUsage),
      useForAll: on(forAll),
    };
  }
  const usageCount = $derived.by(() => {
    const u = usageOps();
    return u.removeDefault.length + u.removePersonal.length + u.setUsage.length + u.useForAll.length;
  });
  const withUsage = $derived(info?.kind === "connection" || info?.kind === "folder");

  const groups = $derived(info ? GROUPS.map((g) => ({ ...g, fields: g.fields.filter((f) => info!.tags.includes(f.tag)) })).filter((g) => g.fields.length) : []);
  const count = $derived(Object.values(checked).filter(Boolean).length + usageCount);

  async function load(list: string[]) {
    error = "";
    try {
      info = await dataApi.multiEditInfo(list);
      targets = list;
      values = {};
      checked = {};
      for (const tag of info.tags) {
        const v = info.common[tag];
        values[tag] = v === undefined ? defaultFor(tag) : v;
      }
    } catch (e) {
      info = null;
      error = errorText(e);
    }
  }

  function defaultFor(tag: string): unknown {
    const f = GROUPS.flatMap((g) => g.fields).find((x) => x.tag === tag);
    if (!f) return "";
    if (f.type === "bool") return false;
    if (f.type === "location") return "TabView";
    if (f.type === "credential" || f.type === "app" || f.type === "number") return null;
    if (f.type === "protocol") return "Ssh";
    return "";
  }

  async function pickChildren() {
    error = "";
    try {
      const list = await dataApi.descendants(ids, filter);
      await load(list);
    } catch (e) {
      error = errorText(e);
    }
  }

  onMount(async () => {
    options = (await app.run(() => dataApi.editorOptions())) ?? null;
    if (!children) await load(ids);
  });

  function set(tag: string, v: unknown) {
    values[tag] = v;
    checked[tag] = true;
  }

  async function save(e: Event) {
    e.preventDefault();
    if (!info || !count || busy) return;
    busy = true;
    error = "";
    const fields: Record<string, unknown> = {};
    for (const [tag, on] of Object.entries(checked)) {
      if (!on) continue;
      let v = values[tag];
      if (v === "" && ["AssignedCredentialsId", "BasePreStartAppId", "BasePostStartAppId", "Port", "DisplayWidth", "DisplayHeight"].includes(tag)) v = null;
      fields[tag] = v;
    }
    try {
      const out = await dataApi.multiEdit(targets, fields, withUsage ? usageOps() : undefined);
      app.toast(
        out.skipped.length ? `Ändrade ${out.updated} objekt; ${out.skipped.length} hoppades över (behörighet saknas): ${out.skipped.join(", ")}` : `Ändrade ${out.updated} objekt`,
        out.skipped.length ? "info" : "success",
      );
      data.close();
    } catch (err) {
      error = errorText(err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Redigera flera objekt" subtitle={info ? `${info.count} ${KIND_LABEL[info.kind]}: ${info.names.slice(0, 4).join(", ")}${info.names.length > 4 ? " …" : ""}` : "Multi-Edit"} width={620} onclose={() => !busy && data.close()}>
  {#if children && !info}
    <div class="field" data-testid="me-children">
      <label for="me-filter"><ListTree size={14} /> Vilka underobjekt i {ids.length === 1 ? "mappen" : `de ${ids.length} mapparna`} ska redigeras?</label>
      <select id="me-filter" class="input" bind:value={filter} data-testid="me-filter">
        {#each FILTERS as f (f.value)}<option value={f.value}>{f.label}</option>{/each}
      </select>
    </div>
  {/if}
  {#if info}
    <form id="me" onsubmit={save} data-testid="multi-edit" data-kind={info.kind}>
      <p class="help">Kryssa i fälten som ska ändras. Bara ikryssade fält skrivs i alla {info.count} objekten; övriga lämnas som de är. Objekt där du saknar behörighet hoppas över.</p>
      {#each groups as g (g.title)}
        <fieldset>
          <legend>{g.title}</legend>
          {#each g.fields as f (f.tag)}
            <div class="row" class:on={checked[f.tag]}>
              <input type="checkbox" bind:checked={checked[f.tag]} aria-label="Ändra {f.label}" data-testid="me-check-{f.tag}" />
              <label for="me-{f.tag}" class="lbl">{f.label}</label>
              <div class="ctl">
                {#if f.type === "bool"}
                  <input id="me-{f.tag}" type="checkbox" checked={!!values[f.tag]} onchange={(e) => set(f.tag, e.currentTarget.checked)} data-testid="me-{f.tag}" />
                {:else if f.type === "protocol"}
                  <select id="me-{f.tag}" class="input" value={values[f.tag]} onchange={(e) => set(f.tag, e.currentTarget.value)} data-testid="me-{f.tag}">
                    {#each options?.protocols ?? [] as p (p.value)}<option value={p.value}>{p.label}</option>{/each}
                  </select>
                {:else if f.type === "location"}
                  <select id="me-{f.tag}" class="input" value={values[f.tag]} onchange={(e) => set(f.tag, e.currentTarget.value)} data-testid="me-{f.tag}">
                    <option value="TabView">Flik</option>
                    <option value="FullScreen">Helskärm</option>
                    <option value="SeparateWindow">Eget fönster (mstsc)</option>
                  </select>
                {:else if f.type === "credential" || f.type === "app"}
                  <select id="me-{f.tag}" class="input" value={values[f.tag] ?? ""} onchange={(e) => set(f.tag, e.currentTarget.value || null)} data-testid="me-{f.tag}">
                    <option value="">(ingen)</option>
                    {#each (f.type === "credential" ? options?.credentials : options?.applications) ?? [] as c (c.id)}<option value={c.id}>{c.path ? `${c.path} / ` : ""}{c.name}</option>{/each}
                  </select>
                {:else}
                  <input
                    id="me-{f.tag}"
                    class="input"
                    type={f.type === "password" ? "password" : "text"}
                    inputmode={f.type === "number" ? "numeric" : undefined}
                    value={values[f.tag] ?? ""}
                    oninput={(e) => set(f.tag, f.type === "number" ? (e.currentTarget.value.trim() === "" ? null : e.currentTarget.value.trim()) : e.currentTarget.value)}
                    autocomplete="off"
                    data-testid="me-{f.tag}"
                  />
                {/if}
                {#if f.hint}<div class="hint">{f.hint}</div>{/if}
              </div>
            </div>
          {/each}
        </fieldset>
      {/each}
      {#if withUsage}
        <fieldset data-testid="me-usage">
          <legend>Användning och personliga värden</legend>
          <p class="hint">Ange användning för alla eller bara dig, eller ta bort standard- eller personliga värden. Val som inte är tillåtna för blocket hoppas över.</p>
          {#each SECTIONS as x (x.sec)}
            <div class="urow">
              <span class="lbl">{x.label}</span>
              <select class="input" value={setUsage[x.sec] ?? ""} onchange={(e) => (setUsage[x.sec] = e.currentTarget.value === "" ? null : Number(e.currentTarget.value))} aria-label="Användning för {x.label}" data-testid="me-usage-{x.sec}">
                <option value="">(oförändrad)</option><option value="0">Standard</option><option value="1">Ärvd</option><option value="2">Personlig</option>
              </select>
              <select class="input" value={forAll[x.sec] ?? ""} onchange={(e) => (forAll[x.sec] = e.currentTarget.value === "" ? null : Number(e.currentTarget.value))} aria-label="För alla användare: {x.label}" title="Gemensam rad för alla användare (kräver SetUseForAll)" data-testid="me-forall-{x.sec}">
                <option value="">Alla användare: (oförändrad)</option><option value="-1">Alla: ingen</option><option value="0">Alla: standard</option><option value="1">Alla: ärvd</option><option value="2">Alla: personlig</option>
              </select>
              <label class="check sm"><input type="checkbox" bind:checked={rmDefault[x.sec]} data-testid="me-rmdef-{x.sec}" /> Ta bort standard</label>
              <label class="check sm"><input type="checkbox" bind:checked={rmPersonal[x.sec]} data-testid="me-rmper-{x.sec}" /> Ta bort personliga</label>
            </div>
          {/each}
        </fieldset>
      {/if}
    </form>
  {/if}
  {#if error}
    <div class="form-error" role="alert" data-testid="me-error"><TriangleAlert size={15} /> {error}</div>
  {/if}
  {#snippet footer()}
    <span class="footer-hint"><SlidersHorizontal size={14} /> {info ? `${count} fält ikryssade` : "Multi-Edit"}</span>
    <button class="btn" onclick={() => data.close()} disabled={busy}>Avbryt</button>
    {#if children && !info}
      <button class="btn primary" onclick={pickChildren} data-testid="me-next">Nästa</button>
    {:else}
      <button class="btn primary" type="submit" form="me" disabled={!info || !count || busy} data-testid="me-save">Spara i {targets.length} objekt</button>
    {/if}
  {/snippet}
</Modal>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    max-height: 62vh;
    overflow: auto;
  }
  fieldset {
    border: 1px solid var(--border);
    border-radius: var(--radius-md);
    padding: 6px 10px 8px;
    margin: 0;
  }
  legend {
    font-size: var(--text-xs);
    color: var(--text-faint);
    padding: 0 4px;
  }
  .row {
    display: grid;
    grid-template-columns: 20px 170px 1fr;
    align-items: center;
    gap: 8px;
    padding: 3px 0;
  }
  .row.on .lbl {
    color: var(--accent);
    font-weight: 600;
  }
  .lbl {
    font-size: var(--text-sm);
  }
  .urow {
    display: grid;
    grid-template-columns: 150px 1fr 1fr auto auto;
    gap: 6px;
    align-items: center;
    padding: 3px 0;
    font-size: var(--text-sm);
  }
  .hint {
    font-size: var(--text-xs);
    color: var(--text-faint);
    margin-top: 2px;
  }
</style>
