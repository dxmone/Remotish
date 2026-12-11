<script lang="ts">
  // Startsidan: snabbanslutning, genvägar, de senast öppnade anslutningarna (på den här datorn) och
  // favoriterna.
  import { Zap, TerminalSquare, Monitor, Usb, FolderInput, Command } from "@lucide/svelte";
  import NodeIcon from "./NodeIcon.svelte";
  import { app } from "../lib/state.svelte";
  import { data } from "../lib/data.svelte";

  let address = $state("");
  const all = $derived(app.connections());
  const recent = $derived.by(() => {
    const byId = new Map(all.filter((c) => c.node.kind === "connection").map((c) => [c.node.id, c]));
    return app.recent.map((id) => byId.get(id)).filter((c) => c !== undefined);
  });
  const favorites = $derived(all.filter((c) => c.node.kind === "favorite"));

  function go(e: Event) {
    e.preventDefault();
    if (address.trim() && app.canQuickConnect) app.quickConnect(address.trim());
  }
</script>

<div class="home">
  <section class="hero">
    <h1>Anslut</h1>
    <p class="muted">SSH, RDP, VNC, Telnet, seriell port och lokalt skal – från en plats.</p>
    <form class="quick" onsubmit={go}>
      <Zap size={18} />
      <input bind:value={address} placeholder="användare@värd:port, rdp://server, telnet://switch, COM3 eller cmd" data-testid="home-quick" disabled={!app.canQuickConnect} />
      <button class="btn primary" type="submit" data-testid="home-quick-go" disabled={!app.canQuickConnect}>Anslut</button>
    </form>
    {#if !app.canQuickConnect}
      <p class="muted" data-testid="quick-denied">Snabbanslutning är avstängd: du saknar behörigheten QuickConnect i den här miljön.</p>
    {/if}
    <div class="shortcuts">
      <button class="chip" onclick={() => app.quickConnect("cmd")} disabled={!app.canQuickConnect}><TerminalSquare size={15} /> Kommandotolk</button>
      <button class="chip" onclick={() => app.quickConnect("powershell")} disabled={!app.canQuickConnect}><TerminalSquare size={15} /> PowerShell</button>
      <button class="chip" onclick={() => (app.paletteOpen = true)}><Command size={15} /> Sök anslutning <span class="kbd">Ctrl K</span></button>
    </div>
  </section>

{#snippet cards(list: typeof all, testid: string)}
    <div class="grid" data-testid={testid}>
      {#each list as c (c.node.id)}
        <button class="card" ondblclick={() => app.connect(c.node.id)} onclick={() => (app.selected = c.node.id)} title={c.path ? `${c.path}
Dubbelklicka för att ansluta` : "Dubbelklicka för att ansluta"}>
          <div class="card-icon"><NodeIcon kind={c.node.kind} protocol={c.node.protocol} size={20} /></div>
          <div class="card-text">
            <div class="card-name">{c.node.text}</div>
            <div class="card-sub mono">{c.node.username ? `${c.node.username}@` : ""}{c.node.host ?? c.node.protocol ?? ""}</div>
          </div>
        </button>
      {/each}
    </div>
  {/snippet}

  {#if all.length}
    <section>
      <h2>Senast anslutna</h2>
      {#if recent.length}
        {@render cards(recent, "home-recent")}
      {:else}
        <p class="muted" data-testid="home-recent-empty">Anslutningar du öppnar visas här.</p>
      {/if}
    </section>
    {#if favorites.length}
      <section>
        <h2>Favoriter</h2>
        {@render cards(favorites, "home-favorites")}
      </section>
    {/if}
  {:else}
    <section class="empty">
      <div class="empty-icons"><Monitor size={22} /><TerminalSquare size={22} /><Usb size={22} /></div>
      <h2>Inga sparade anslutningar ännu</h2>
      <p class="muted">Snabbanslut ovan, eller importera från SecureCRT, Rocket eller .rdp-filer.</p>
      <button class="btn" onclick={(e) => data.showMenu(e, data.importMenu())} data-testid="home-import"><FolderInput size={15} /> Importera</button>
    </section>
  {/if}
</div>

<style>
  .home {
    height: 100%;
    overflow: auto;
    padding: 56px clamp(24px, 6vw, 96px) 40px;
    background:
      radial-gradient(900px 400px at 15% -10%, var(--accent-soft), transparent 70%),
      var(--bg);
  }
  .hero {
    max-width: 760px;
  }
  h1 {
    margin: 0;
    font: 600 34px/1.1 var(--font-display);
    letter-spacing: -0.02em;
  }
  .hero p {
    margin: 8px 0 22px;
    font-size: 15px;
  }
  .quick {
    display: flex;
    align-items: center;
    gap: 12px;
    height: 52px;
    padding: 0 8px 0 16px;
    border-radius: var(--radius-lg);
    border: 1px solid var(--border-strong);
    background: var(--bg-elevated);
    color: var(--accent);
    box-shadow: 0 8px 24px -12px rgba(0, 0, 0, 0.4);
  }
  .quick:focus-within {
    border-color: var(--accent);
    box-shadow: var(--focus);
  }
  .quick input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: none;
    background: none;
    font-size: 15px;
    color: var(--text);
    user-select: text;
  }
  .quick .btn {
    height: 36px;
  }
  .shortcuts {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 14px;
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    height: 30px;
    padding: 0 12px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--surface);
    font-size: var(--text-sm);
    color: var(--text-muted);
    cursor: pointer;
  }
  .chip:hover:not(:disabled) {
    color: var(--text);
    border-color: var(--border-strong);
  }
  .chip:disabled {
    opacity: 0.5;
    cursor: default;
  }
  section + section {
    margin-top: 44px;
  }
  h2 {
    margin: 0 0 14px;
    font: 600 var(--text-sm) var(--font-ui);
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--text-faint);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(240px, 1fr));
    gap: 10px;
  }
  .card {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px 14px;
    border-radius: var(--radius-md);
    border: 1px solid var(--border);
    background: var(--surface);
    text-align: left;
    cursor: pointer;
    transition: border-color var(--fast) var(--ease), transform var(--fast) var(--ease);
  }
  .card:hover {
    border-color: var(--border-strong);
    transform: translateY(-1px);
  }
  .card-icon {
    display: grid;
    place-items: center;
    width: 38px;
    height: 38px;
    border-radius: var(--radius-sm);
    background: var(--bg-sunken);
    flex: none;
  }
  .card-text {
    min-width: 0;
  }
  .card-name {
    font-weight: 600;
    font-size: var(--text-sm);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .card-sub {
    font-size: var(--text-xs);
    color: var(--text-faint);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .empty {
    max-width: 520px;
    padding: 28px;
    border: 1px dashed var(--border-strong);
    border-radius: var(--radius-lg);
  }
  .empty-icons {
    display: flex;
    gap: 10px;
    color: var(--text-faint);
    margin-bottom: 12px;
  }
  .empty h2 {
    text-transform: none;
    letter-spacing: 0;
    font-size: var(--text-lg);
    color: var(--text);
    margin-bottom: 6px;
  }
  .empty p {
    margin: 0 0 16px;
  }
</style>
