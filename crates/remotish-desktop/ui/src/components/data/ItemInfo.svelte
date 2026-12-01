<script lang="ts">
  // Informationspanel för ett objekt: typ, plats, id, behörigheter och egenskapsblock.
  import { onMount } from "svelte";
  import { ShieldCheck, ShieldAlert, Shield, Copy, Star, Users, Lock } from "@lucide/svelte";
  import { dataApi, type ItemInfo } from "../../lib/api-data";
  import { errorText } from "../../lib/api";
  import { app } from "../../lib/state.svelte";

  let { id }: { id: string } = $props();

  let info = $state<ItemInfo | null>(null);
  let error = $state("");

  onMount(async () => {
    try {
      info = await dataApi.itemInfo(id);
    } catch (e) {
      error = errorText(e);
    }
  });

  const KIND: Record<string, string> = {
    connection: "Anslutning",
    credential: "Inloggningsuppgift",
    application: "Externt program",
    favorite: "Favorit",
    "folder-connections": "Anslutningsmapp",
    "folder-credentials": "Mapp för inloggningar",
    "folder-applications": "Programmapp",
    "folder-favorites": "Favoritmapp",
    keyfile: "Nyckelfil",
    layout: "Layout",
    view: "Vy",
  };
  const IDENT: Record<string, string> = {
    _Read_: "Läsa",
    _Edit_: "Redigera",
    _Delete_: "Ta bort",
    _EditPer_: "Egna inställningar",
    _CreateSubItems_: "Skapa underobjekt",
    _Private_: "Privat",
    ChangeOfCreds: "Byta inloggning",
    ChangeOfDefaultCreds: "Byta standardinloggning",
    ChangeOfPersonalCreds: "Byta egen inloggning",
  };
  const ident = (i: string) => IDENT[i] ?? i;

  function copy(text: string) {
    navigator.clipboard.writeText(text).then(() => app.toast("Kopierat", "success"));
  }
</script>

<div class="info" data-testid="item-info">
  {#if error}
    <p class="muted">{error}</p>
  {:else if info}
    <section>
      <h3>Objekt</h3>
      <dl>
        <dt>Typ</dt><dd>{KIND[info.kind] ?? info.kind}</dd>
        <dt>Plats</dt><dd>{info.path || "–"}</dd>
        {#if info.children}<dt>Innehåll</dt><dd>{info.children} objekt</dd>{/if}
        <dt>Delning</dt><dd>{info.shared ? "Delad" : "Personlig"}{#if info.private} · <Lock size={11} /> privat{/if}</dd>
        {#if info.favorite}<dt>Favorit</dt><dd><Star size={12} /> Ja</dd>{/if}
        {#if info.externalId}<dt>Externt id</dt><dd class="mono small">{info.externalId}</dd>{/if}
        <dt>Id</dt>
        <dd class="id">
          <span class="mono small">{info.id}</span>
          <button class="btn ghost icon sm" title="Kopiera id" aria-label="Kopiera id" onclick={() => copy(info!.id)}><Copy size={13} /></button>
        </dd>
      </dl>
    </section>

    {#if info.security}
      {@const s = info.security}
      <section data-testid="item-security">
        <h3>Behörigheter</h3>
        <div class="me" class:bad={s.effective === "granted" && s.idents.length === 0}>
          {#if s.effective === "admin"}<ShieldCheck size={16} />{:else if s.effective === "granted" && s.idents.length === 0}<ShieldAlert size={16} />{:else}<Shield size={16} />{/if}
          <div>
            <div class="who">Du ({s.me})</div>
            <div class="what">
              {#if s.effective === "admin"}Administratör – alla rättigheter
              {:else if s.effective === "unrestricted"}Behörigheter är inte aktiverade i miljön
              {:else if s.idents.length === 0}Inga rättigheter
              {:else}{s.idents.map(ident).join(", ")}{/if}
            </div>
            {#if s.inheritedFrom}<div class="from">ärvt från {s.inheritedFrom}</div>{/if}
          </div>
        </div>
        {#if s.direct.length}
          <ul class="groups">
            {#each s.direct as g (g.group)}
              <li>
                <span class="g"><Users size={13} /> {g.group}</span>
                <span class="chips">{#each g.idents as i (i)}<span class="chip">{ident(i)}</span>{/each}</span>
              </li>
            {/each}
          </ul>
        {:else}
          <p class="faint small">Inga egna tilldelningar – ärver från mappen.</p>
        {/if}
      </section>
    {/if}

    {#if info.blocks.length}
      <section>
        <h3>Egenskapsblock ({info.blocks.length})</h3>
        <ul class="blocks">
          {#each info.blocks as b, i (i)}
            <li title={b.role}>
              <span>{b.label}{b.personal ? " (personlig)" : ""}</span>
              <span class="faint small">{b.size} tecken</span>
            </li>
          {/each}
        </ul>
      </section>
    {/if}
  {/if}
</div>

<style>
  .info {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  section {
    padding: 14px 16px;
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    background: var(--bg-elevated);
  }
  h3 {
    margin: 0 0 10px;
    font: 600 var(--text-xs) var(--font-ui);
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--text-faint);
  }
  dl {
    display: grid;
    grid-template-columns: 86px 1fr;
    gap: 6px 10px;
    margin: 0;
    font-size: var(--text-sm);
  }
  dt {
    color: var(--text-faint);
  }
  dd {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
    display: flex;
    align-items: center;
    gap: 4px;
    user-select: text;
  }
  .id {
    justify-content: space-between;
  }
  .small {
    font-size: var(--text-xs);
  }
  .me {
    display: flex;
    gap: 10px;
    padding: 10px;
    border-radius: var(--radius-md);
    background: var(--accent-soft);
    color: var(--accent);
    font-size: var(--text-sm);
  }
  .me.bad {
    background: color-mix(in srgb, var(--danger) 12%, transparent);
    color: var(--danger);
  }
  .me :global(svg) {
    flex: none;
    margin-top: 1px;
  }
  .who {
    font-weight: 600;
    color: var(--text);
  }
  .what {
    color: var(--text-muted);
  }
  .from {
    font-size: var(--text-xs);
    color: var(--text-faint);
  }
  .groups,
  .blocks {
    list-style: none;
    margin: 10px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
    font-size: var(--text-sm);
  }
  .groups li {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .g {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-weight: 600;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .chip {
    font-size: 10.5px;
    padding: 1px 7px;
    border-radius: 999px;
    border: 1px solid var(--border-strong);
    color: var(--text-muted);
  }
  .blocks li {
    display: flex;
    justify-content: space-between;
    gap: 8px;
  }
  p {
    margin: 10px 0 0;
  }
</style>
