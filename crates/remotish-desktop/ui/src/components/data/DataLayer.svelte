<script lang="ts">
  // Dialoger och menyer för miljöer, import, variabler och synk. Monteras en gång i App.svelte.
  import "./forms.css";
  import { onMount } from "svelte";
  import ContextMenu from "../ContextMenu.svelte";
  import EnvFileDialog from "./EnvFileDialog.svelte";
  import SqlDialog from "./SqlDialog.svelte";
  import RocketEnvsDialog from "./RocketEnvsDialog.svelte";
  import ImportDialog from "./ImportDialog.svelte";
  import VariablesDialog from "./VariablesDialog.svelte";
  import SyncDialog from "./SyncDialog.svelte";
  import MultiEditDialog from "./MultiEditDialog.svelte";
  import PortableDialog from "./PortableDialog.svelte";
  import OfflineSyncDialog from "./OfflineSyncDialog.svelte";
  import NodeIcon from "../NodeIcon.svelte";
  import { data } from "../../lib/data.svelte";
  import { app } from "../../lib/state.svelte";

  onMount(() => data.init());
</script>

{#if data.dragging && data.dragPos}
  {@const n = app.find(data.dragging)}
  {@const many = app.isSelected(data.dragging) && app.selection.length > 1 ? app.selection.length : 0}
  {#if n}
    <div class="ghost" class:ok={!!data.dropTarget} style:left="{data.dragPos.x + 14}px" style:top="{data.dragPos.y + 8}px" aria-hidden="true">
      <NodeIcon kind={n.kind} protocol={n.protocol} size={14} />
      <span>{many ? `${many} objekt` : n.text}</span>
      {#if data.dropTarget}<span class="to">→ {app.find(data.dropTarget)?.text}</span>{/if}
    </div>
  {/if}
{/if}

{#if data.menu}
  <ContextMenu {...data.menu} onclose={() => (data.menu = null)} />
{/if}

{#if data.dialog}
  {@const d = data.dialog}
  {#key d}
    {#if d.kind === "local"}
      <EnvFileDialog mode={d.create ? "local-create" : "local-open"} />
    {:else if d.kind === "rocket-file"}
      <EnvFileDialog mode="rocket-file" initialPath={d.path ?? ""} initialError={d.error ?? ""} />
    {:else if d.kind === "sql"}
      <SqlDialog prefill={d.prefill} name={d.name} remember={d.remember} initialError={d.error ?? ""} />
    {:else if d.kind === "rocket-envs"}
      <RocketEnvsDialog />
    {:else if d.kind === "import-securecrt"}
      <ImportDialog source="securecrt" />
    {:else if d.kind === "import-securecrt-xml"}
      <ImportDialog source="securecrt-xml" />
    {:else if d.kind === "import-rdp"}
      <ImportDialog source="rdp" />
    {:else if d.kind === "variables"}
      <VariablesDialog />
    {:else if d.kind === "sync-ad"}
      <SyncDialog source="ad" />
    {:else if d.kind === "sync-keepass"}
      <SyncDialog source="keepass" />
    {:else if d.kind === "multi-edit"}
      <MultiEditDialog ids={d.ids} />
    {:else if d.kind === "multi-children"}
      <MultiEditDialog ids={d.ids} children />
    {:else if d.kind === "portable"}
      <PortableDialog />
    {:else if d.kind === "offline-sync"}
      <OfflineSyncDialog />
    {/if}
  {/key}
{/if}

<style>
  .ghost {
    position: fixed;
    z-index: 80;
    display: flex;
    align-items: center;
    gap: 6px;
    max-width: 320px;
    padding: 5px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--border-strong);
    background: var(--bg-elevated);
    box-shadow: var(--shadow-lg);
    font-size: var(--text-sm);
    pointer-events: none;
    white-space: nowrap;
    opacity: 0.92;
  }
  .ghost.ok {
    border-color: var(--accent);
  }
  .to {
    color: var(--accent);
    overflow: hidden;
    text-overflow: ellipsis;
  }
</style>
