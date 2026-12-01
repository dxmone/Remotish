<script lang="ts">
  // En rad i anslutningsträdet med barn. Dubbelklick/Enter ansluter, pilar fäller ut/in.
  import { ChevronRight, Lock, LockKeyhole, MonitorUp, Ban, UserRound, MonitorSmartphone } from "@lucide/svelte";
  import Self from "./TreeItem.svelte";
  import NodeIcon from "./NodeIcon.svelte";
  import { app } from "../lib/state.svelte";
  import type { TreeNode } from "../lib/api";
  import { data } from "../lib/data.svelte";

  let { node, depth = 0, filter = "", oncontext }: { node: TreeNode; depth?: number; filter?: string; oncontext: (e: MouseEvent, n: TreeNode) => void } = $props();

  // Sessionsnoder (SessionWatcher) under anslutningen efter "Uppdatera sessioner".
  const sessions = $derived(node.kind === "connection" ? data.sessionNodes[node.id] : undefined);
  const isFolder = $derived(node.kind.startsWith("folder") || node.children.length > 0 || !!sessions?.length);
  // Statusbilder (LockStatusSettings.ImageId…; Connection_Connected för egna anslutningar).
  const STATE_IMAGES = { connected: MonitorUp, forbidden: Ban, checkedOut: LockKeyhole, otherUser: UserRound, custom: LockKeyhole } as const;
  const open = $derived(filter ? true : !!app.expanded[node.id]);
  // Rotmapparna har samma id i alla miljöer; visa svenska namn utan att ändra datan.
  const ROOT_LABELS: Record<string, string> = {
    "folder-connections": "Anslutningar",
    "folder-credentials": "Inloggningsuppgifter",
    "folder-applications": "Program",
    "folder-favorites": "Favoriter",
    "folder-layouts": "Layouter",
    "folder-views": "Vyer",
  };
  const label = $derived(depth === 0 && ROOT_LABELS[node.kind] ? ROOT_LABELS[node.kind] : node.text);
  const connectable = $derived(node.kind === "connection" || node.kind === "favorite");

  function matches(n: TreeNode, q: string): boolean {
    const t = `${n.text} ${n.host ?? ""} ${n.description ?? ""}`.toLowerCase();
    return t.includes(q) || n.children.some((c) => matches(c, q));
  }
  const visible = $derived(!filter || matches(node, filter.toLowerCase()));

  function toggle() {
    app.expanded[node.id] = !app.expanded[node.id];
  }

  function activate() {
    if (connectable) app.connect(node.id);
    else if (node.kind === "application") data.runApp(node.id);
    else if (isFolder) toggle();
  }

  function keydown(e: KeyboardEvent) {
    if (data.navigate(e, node.id)) {
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    if (e.key === "Enter" && app.selection.length > 1 && app.isSelected(node.id)) {
      // Enter med flera markerade anslutningar: "Anslut alla".
      const ids = app.selection.filter((id) => ["connection", "favorite"].includes(app.find(id)?.kind ?? ""));
      if (ids.length) data.connectAll(ids);
    } else if (e.key === "Enter") activate();
    else if (e.key === "ArrowRight" && isFolder) app.expanded[node.id] = true;
    else if (e.key === "ArrowLeft" && isFolder) app.expanded[node.id] = false;
    else return;
    e.preventDefault();
  }
</script>

{#if visible}
  <div
    class="row"
    class:selected={app.isSelected(node.id)}
    class:focus={app.selected === node.id && app.selection.length > 1}
    class:drop={data.dropTarget === node.id}
    class:dragged={data.dragging === node.id}
    class:cut={data.cut.includes(node.id)}
    style:padding-left="{8 + depth * 14}px"
    role="treeitem"
    aria-selected={app.isSelected(node.id)}
    aria-expanded={isFolder ? open : undefined}
    tabindex="0"
    data-testid="tree-item"
    data-kind={node.kind}
    data-id={node.id}
    data-session-refreshes={data.sessionWatch[node.id]}
    data-session-interval={node.kind === "connection" ? data.sessionRefreshMs : undefined}
    onclick={(e) => data.clickRow(e, node.id)}
    ondblclick={activate}
    onpointerdown={(e) => data.startDrag(e, node)}
    onkeydown={keydown}
    oncontextmenu={(e) => {
      e.preventDefault();
      // Högerklick inom en markering behåller den (snabbmenyn gäller då alla markerade).
      if (!app.isSelected(node.id)) app.selected = node.id;
      oncontext(e, node);
    }}
  >
    <button
      class="chev"
      class:open
      class:hidden={!isFolder}
      tabindex="-1"
      aria-label={open ? "Fäll in" : "Fäll ut"}
      onclick={(e) => {
        e.stopPropagation();
        toggle();
      }}><ChevronRight size={14} /></button
    >
    {#if node.itemState?.overrideImage}
      {@const StateIcon = STATE_IMAGES[node.itemState.image] ?? LockKeyhole}
      <!-- OverrideNavigationImage: statusbilden ersätter nodens egen bild. -->
      <span class="state-image" class:other={!node.itemState.mine} data-testid="item-state-image" data-image={node.itemState.image}><StateIcon size={16} /></span>
    {:else}
      <NodeIcon kind={node.kind} protocol={node.protocol} {open} />
    {/if}
    <span class="text">{label}</span>
    {#if node.private}<span class="priv" title="Privat – syns bara för dig" data-testid="tree-private"><Lock size={11} /></span>{/if}
    {#if node.itemState}
      {@const st = node.itemState}
      <!-- Objektstatus: utcheckad och/eller ansluten. -->
      <span class="state" class:other={!st.mine} class:locked={st.state !== "connected"} title={st.comment ? `${st.text}: ${st.comment}` : st.text} data-testid="item-state" data-state={st.state} data-mine={st.mine}>
        {#if st.state === "connected"}<MonitorUp size={11} />{:else}<LockKeyhole size={11} />{/if}
      </span>
    {/if}
    {#if data.ping[node.id]}
      {@const p = data.ping[node.id]}
      <span class="ping" class:ok={p.ok} title={p.ok ? `Svarar på ping (${p.ms} ms)` : `Svarar inte på ping: ${p.error ?? ""}`} data-testid="ping-status" data-ok={p.ok}></span>
    {/if}
    {#if connectable && node.host}
      <span class="host">{node.host}</span>
    {/if}
  </div>
  {#if isFolder && open}
    <div role="group">
      {#each node.children as child (child.id)}
        <Self node={child} depth={depth + 1} {filter} {oncontext} />
      {/each}
      {#each sessions ?? [] as s (s.id)}
        <!-- Sessionsnod: "{användare} on {klient}{ via RDP/ICA} (Active/Disconnected)" (Session_Text). -->
        <div
          class="row session"
          class:inactive={!s.active}
          style:padding-left="{8 + (depth + 1) * 14 + 20}px"
          role="treeitem"
          aria-selected="false"
          tabindex="-1"
          data-testid="session-node"
          data-session={s.id}
          oncontextmenu={(e) => {
            e.preventDefault();
            data.sessionMenu(e, node.id, s);
          }}
          ondblclick={() => data.sessionInfo(node.id, s)}
        >
          <MonitorSmartphone size={14} />
          <span class="text">{s.text}</span>
        </div>
      {/each}
    </div>
  {/if}
{/if}

<style>
  .ping {
    flex: none;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--danger, #e5484d);
  }
  .ping.ok {
    background: var(--success, #30a46c);
  }
  .state-image {
    display: inline-flex;
    flex: none;
    color: var(--success, #30a46c);
  }
  .state-image.other {
    color: var(--danger, #e5484d);
  }
  .row.session.inactive {
    opacity: 0.6;
  }
  .state {
    display: inline-flex;
    flex: none;
    color: var(--success, #30a46c);
  }
  .state.locked {
    color: var(--warning, #e2a336);
  }
  .state.other {
    color: var(--danger, #e5484d);
  }
  .priv {
    display: inline-flex;
    color: var(--text-faint, var(--text-muted));
    flex: none;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 6px;
    height: 28px;
    padding-right: 10px;
    margin: 0 6px;
    border-radius: var(--radius-sm);
    cursor: default;
    color: var(--text);
    font-size: var(--text-sm);
    outline: none;
  }
  .row:hover {
    background: var(--surface-hover);
  }
  .row.selected {
    background: var(--accent-soft);
  }
  .row.focus {
    box-shadow: inset 0 0 0 1px var(--accent);
  }
  .row.drop {
    background: var(--accent-soft);
    box-shadow: inset 0 0 0 1px var(--accent);
  }
  .row.dragged,
  .row.cut {
    opacity: 0.5;
  }
  .row:focus-visible {
    box-shadow: var(--focus);
  }
  .chev {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 16px;
    height: 16px;
    padding: 0;
    border: 0;
    background: none;
    color: var(--text-faint);
    cursor: pointer;
    transition: transform var(--fast) var(--ease);
    flex: none;
  }
  .chev.open {
    transform: rotate(90deg);
  }
  .chev.hidden {
    visibility: hidden;
  }
  .text {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .host {
    flex: none;
    max-width: 45%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-faint);
    font-size: var(--text-xs);
    font-family: var(--font-mono);
  }
</style>
