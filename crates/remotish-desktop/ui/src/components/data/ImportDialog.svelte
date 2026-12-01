<script lang="ts">
  // Import av anslutningar: SecureCRT:s sessionskatalog (.ini), SecureCRT:s XML-export eller
  // .rdp-filer. Lösenord tas inte med.
  import { onMount } from "svelte";
  import { FolderInput, TriangleAlert } from "@lucide/svelte";
  import Modal from "../Modal.svelte";
  import PathField from "./PathField.svelte";
  import { dataApi } from "../../lib/api-data";
  import { errorText, type TreeNode } from "../../lib/api";
  import { data } from "../../lib/data.svelte";
  import { app } from "../../lib/state.svelte";
  import { crtApi } from "../../lib/api-crt";

  let { source }: { source: "securecrt" | "securecrt-xml" | "rdp" } = $props();

  const xml = $derived(source === "securecrt-xml");
  let path = $state("");
  let folder = $state((() => (source === "rdp" ? "RDP-filer" : "SecureCRT"))());
  let busy = $state(false);
  let error = $state("");

  onMount(async () => {
    if (source === "securecrt") {
      const d = await app.run(() => dataApi.importDefaults());
      if (d?.securecrtDir && !path) path = d.securecrtDir;
    }
  });

  async function submit(e: Event) {
    e.preventDefault();
    busy = true;
    error = "";
    try {
      let skipped: string[] = [];
      const n =
        source === "securecrt"
          ? await dataApi.importSecureCrt(path.trim(), folder)
          : source === "securecrt-xml"
            ? await crtApi.xmlImport(path.trim(), folder).then((r) => ((skipped = r.skipped), r.count))
            : await dataApi.importRdp(
                path.split(";").map((p) => p.trim()).filter(Boolean),
                folder,
              );
      app.toast(`Importerade ${n} anslutningar till ${folder}${skipped.length ? ` (alternativ som saknas i Remotish hoppades över: ${skipped.slice(0, 6).join(", ")}${skipped.length > 6 ? " …" : ""})` : ""}`, "success");
      await app.refreshTree();
      const target = app.tree.find((r) => r.kind === "folder-connections")?.children.find((c) => c.text === folder.trim());
      if (target) {
        const expand = (n: TreeNode) => {
          app.expanded[n.id] = true;
          n.children.forEach(expand);
        };
        expand(target);
        app.selected = target.id;
      }
      data.close();
    } catch (err) {
      error = errorText(err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal
  title={xml ? "Importera inställningar från XML-fil" : source === "securecrt" ? "Importera från SecureCRT" : "Importera .rdp-filer"}
  subtitle={xml ? "SecureCRT:s XML-export (Tools → Export Settings): sessionerna med mappar blir anslutningar som utgår från Default-sessionen. Lösenord importeras inte." : source === "securecrt" ? "Sessionerna (.ini) med mappstruktur blir anslutningar. Lösenord importeras inte." : "Varje .rdp-fil blir en RDP-anslutning med skärm- och omdirigeringsinställningar."}
  width={540}
  onclose={() => data.close()}
>
  <form id="import" onsubmit={submit}>
    <div class="field">
      <label for="imp-path">{xml ? "XML-fil" : source === "securecrt" ? "Sessionskatalog" : "Filer"}</label>
      <PathField
        id="imp-path"
        bind:value={path}
        testid="import-path"
        placeholder={xml ? "C:\\…\\SecureCRT-export.xml" : source === "securecrt" ? "%APPDATA%\\VanDyke\\Config\\Sessions" : "C:\\…\\server.rdp; C:\\…\\annan.rdp"}
        pick={xml ? { title: "Välj SecureCRT:s XML-export", mode: "open", filters: [["XML", ["xml"]]] } : source === "securecrt" ? { title: "Välj SecureCRT:s sessionskatalog", mode: "folder" } : { title: "Välj .rdp-filer", mode: "open-many", filters: [["RDP-fil", ["rdp"]]] }}
      />
      {#if source === "rdp"}<span class="help">Flera filer separeras med semikolon.</span>{/if}
    </div>
    <div class="field">
      <label for="imp-folder">Mapp under Anslutningar</label>
      <input id="imp-folder" class="input" bind:value={folder} data-testid="import-folder" />
    </div>
    {#if error}
      <div class="form-error" role="alert" data-testid="import-error"><TriangleAlert size={15} /> {error}</div>
    {/if}
  </form>
  {#snippet footer()}
    <span class="footer-hint"><FolderInput size={14} /> Befintliga mappar återanvänds</span>
    <button class="btn" onclick={() => data.close()}>Avbryt</button>
    <button class="btn primary" type="submit" form="import" disabled={busy || !path.trim()} data-testid="import-ok">{busy ? "Importerar…" : "Importera"}</button>
  {/snippet}
</Modal>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
</style>
