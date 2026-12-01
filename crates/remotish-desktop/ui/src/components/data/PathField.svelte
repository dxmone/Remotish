<script lang="ts">
  // Textfält för en sökväg med knapp som öppnar Windows fil- eller mappväljare.
  import { FolderOpen } from "@lucide/svelte";
  import { dataApi, type PickOptions } from "../../lib/api-data";
  import { app } from "../../lib/state.svelte";

  let {
    value = $bindable(""),
    id,
    placeholder = "",
    pick = {},
    testid,
    onpicked,
  }: { value?: string; id?: string; placeholder?: string; pick?: PickOptions; testid?: string; onpicked?: (paths: string[]) => void } = $props();

  async function browse() {
    const dir = value ? value.replace(/[\\/][^\\/]*$/, "") : pick.directory;
    const paths = await app.run(() => dataApi.pick({ ...pick, directory: dir || pick.directory }));
    if (paths && paths.length) {
      value = pick.mode === "open-many" ? paths.join("; ") : paths[0];
      onpicked?.(paths);
    }
  }
</script>

<div class="path">
  <input {id} class="input mono" bind:value {placeholder} autocomplete="off" spellcheck="false" data-testid={testid} />
  <button type="button" class="btn icon" title="Bläddra…" aria-label="Bläddra" onclick={browse}><FolderOpen size={15} /></button>
</div>

<style>
  .path {
    display: flex;
    gap: 6px;
  }
  .path .input {
    flex: 1;
    min-width: 0;
    font-size: var(--text-sm);
  }
  .path .btn {
    height: 34px;
    width: 34px;
    flex: none;
  }
</style>
