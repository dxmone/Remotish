<script lang="ts">
  // Rocket-miljöerna på datorn (environments.json): öppna en filmiljö eller databas direkt.
  import { onMount } from "svelte";
  import { FileLock2, Database, Globe, ChevronRight, Lock, RefreshCw, TriangleAlert } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import PathField from "./PathField.svelte";
  import { dataApi, type RocketEnv, type RocketEnvList } from "../../lib/api-data";
  import { errorText } from "../../lib/api";
  import { data } from "../../lib/data.svelte";

  let list = $state<RocketEnvList | null>(null);
  let path = $state("");
  let error = $state("");
  let loading = $state(false);

  async function load(p?: string) {
    loading = true;
    error = "";
    try {
      list = await dataApi.rocketEnvironments(p);
      path = list.path;
    } catch (e) {
      error = errorText(e);
    } finally {
      loading = false;
    }
  }

  onMount(() => load());

  function open(env: RocketEnv) {
    if (env.kind === "file" && env.path) data.open({ kind: "rocket-file", path: env.path });
    else if (env.kind === "database") data.open({ kind: "sql", prefill: env.sql ?? undefined, name: env.name });
  }

  const kindLabel = { file: "Filmiljö", database: "SQL Server", http: "Webbtjänst" };
</script>

<Modal title="Rocket-miljöer på datorn" subtitle="Miljöerna som Rocket Remote Desktop känner till för den här användaren." width={600} onclose={() => data.close()}>
  <div class="field">
    <label for="envs-path">Miljölista</label>
    <div class="pathrow">
      <PathField id="envs-path" bind:value={path} testid="envs-path" pick={{ title: "Välj environments.json", filters: [["Rocket-miljölista", ["json"]]] }} onpicked={(p) => load(p[0])} />
      <button class="btn icon" title="Läs igen" aria-label="Läs igen" onclick={() => load(path)}><RefreshCw size={15} /></button>
    </div>
  </div>

  {#if error}
    <div class="form-error" role="alert"><TriangleAlert size={15} /> {error}</div>
  {:else if loading && !list}
    <div class="empty"><span class="spinner"></span> Läser…</div>
  {:else if list && !list.exists}
    <div class="empty">Rocket Remote Desktop har ingen miljölista här. Välj en annan fil ovan.</div>
  {:else if list && list.environments.length === 0}
    <div class="empty">Miljölistan är tom.</div>
  {:else if list}
    <ul class="envs" data-testid="rocket-envs">
      {#each list.environments as env, i (i)}
        {@const Icon = env.kind === "file" ? FileLock2 : env.kind === "database" ? Database : Globe}
        <li>
          <button class="env" disabled={env.kind === "http"} onclick={() => open(env)} data-testid="rocket-env">
            <span class="ic"><Icon size={17} /></span>
            <span class="txt">
              <span class="name">{env.name}</span>
              <span class="sub mono">
                {#if env.path}{env.path}{:else if env.sql}{env.sql.server}{env.sql.instance ? `\\${env.sql.instance}` : ""}{env.sql.port ? `,${env.sql.port}` : ""} / {env.sql.database}{:else if env.protected}<Lock size={11} /> skyddad anslutningssträng – ange servern själv{:else}–{/if}
              </span>
            </span>
            <span class="kind">{kindLabel[env.kind]}</span>
            {#if env.kind !== "http"}<ChevronRight size={15} />{/if}
          </button>
        </li>
      {/each}
    </ul>
  {/if}
</Modal>

<style>
  .pathrow {
    display: flex;
    gap: 6px;
  }
  .pathrow :global(.path) {
    flex: 1;
  }
  .pathrow > .btn {
    height: 34px;
    width: 34px;
  }
  .empty {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 20px;
    border: 1px dashed var(--border-strong);
    border-radius: var(--radius-md);
    color: var(--text-muted);
    font-size: var(--text-sm);
  }
  .envs {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
    max-height: 46vh;
    overflow: auto;
  }
  .env {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    padding: 10px 12px;
    border-radius: var(--radius-md);
    border: 1px solid var(--border);
    background: var(--surface);
    color: var(--text-faint);
    text-align: left;
    cursor: pointer;
  }
  .env:hover:not(:disabled) {
    border-color: var(--border-strong);
    background: var(--surface-hover);
  }
  .env:focus-visible {
    outline: none;
    box-shadow: var(--focus);
  }
  .env:disabled {
    opacity: 0.55;
    cursor: default;
  }
  .ic {
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    border-radius: var(--radius-sm);
    background: var(--accent-soft);
    color: var(--accent);
    flex: none;
  }
  .txt {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .name {
    color: var(--text);
    font-weight: 600;
    font-size: var(--text-sm);
  }
  .sub {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--text-xs);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .kind {
    font-size: var(--text-xs);
    padding: 2px 8px;
    border-radius: 999px;
    border: 1px solid var(--border);
    color: var(--text-muted);
    flex: none;
  }
</style>
