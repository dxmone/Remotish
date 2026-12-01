<script lang="ts">
  // Öppna/skapa en lokal Remotish-miljöfil, eller öppna en Rocket-filmiljö med miljölösenord.
  import { HardDrive, FileLock2, TriangleAlert } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import PathField from "./PathField.svelte";
  import { dataApi } from "../../lib/api-data";
  import { errorText } from "../../lib/api";
  import { data } from "../../lib/data.svelte";
  import { app } from "../../lib/state.svelte";

  let { mode, initialPath = "" }: { mode: "local-open" | "local-create" | "rocket-file"; initialPath?: string } = $props();

  let path = $state((() => initialPath)());
  let password = $state("");
  let busy = $state(false);
  let error = $state("");

  const rocket = $derived(mode === "rocket-file");
  const title = $derived(rocket ? "Öppna Rocket-filmiljö" : mode === "local-create" ? "Ny lokal miljöfil" : "Öppna lokal miljöfil");
  const subtitle = $derived(
    rocket ? "settings.json eller .rde från Rocket Remote Desktop. Ändringar sparas i filen (en .bak skrivs)." : "En Remotish-miljö i en SQLite-fil (.remotish).",
  );

  async function submit(e: Event) {
    e.preventDefault();
    if (!path.trim()) {
      error = "Välj en fil";
      return;
    }
    busy = true;
    error = "";
    try {
      if (rocket) await dataApi.openRocketFile(path.trim(), password);
      else {
        const create = mode === "local-create";
        const p = path.trim();
        await dataApi.openLocal(create && !/\.remotish$/i.test(p) ? `${p}.remotish` : p, create);
      }
      await app.refreshInfo();
      app.toast(`Öppnade ${app.info?.environment ?? "miljön"}`, "success");
      data.close();
    } catch (err) {
      error = errorText(err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal {title} {subtitle} width={520} onclose={() => data.close()}>
  <form id="env-file" onsubmit={submit}>
    <div class="field">
      <label for="env-path">{rocket ? "Miljöfil" : "Fil"}</label>
      <PathField
        id="env-path"
        bind:value={path}
        testid="env-path"
        placeholder={rocket ? "%APPDATA%\\Rocket Remote Desktop\\20.0\\settings.json" : "C:\\Användare\\…\\miljö.remotish"}
        pick={rocket
          ? { title: "Välj Rocket-miljö", filters: [["Rocket-miljö", ["json", "rde"]]] }
          : mode === "local-create"
            ? { title: "Ny Remotish-miljö", mode: "save", fileName: "miljö.remotish", filters: [["Remotish-miljö", ["remotish"]]] }
            : { title: "Öppna Remotish-miljö", filters: [["Remotish-miljö", ["remotish"]]] }}
      />
    </div>
    {#if rocket}
      <div class="field">
        <label for="env-pw">Miljölösenord</label>
        <input id="env-pw" class="input" type="password" bind:value={password} autocomplete="off" data-testid="env-password" />
      </div>
    {/if}
    {#if error}
      <div class="form-error" role="alert" data-testid="env-error"><TriangleAlert size={15} /> {error}</div>
    {/if}
  </form>
  {#snippet footer()}
    <span class="footer-hint">{#if rocket}<FileLock2 size={14} />{:else}<HardDrive size={14} />{/if} Öppna sessioner stängs vid byte</span>
    <button class="btn" onclick={() => data.close()}>Avbryt</button>
    <button class="btn primary" type="submit" form="env-file" disabled={busy} data-testid="env-ok">{busy ? "Öppnar…" : mode === "local-create" ? "Skapa" : "Öppna"}</button>
  {/snippet}
</Modal>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
</style>
