<script lang="ts">
  // Ikon för en nod i trädet: mappar, inloggningsuppgifter och anslutningar efter protokoll.
  import {
    Folder, FolderOpen, Monitor, TerminalSquare, Globe, KeyRound, AppWindow, Star, Cable, FolderTree,
    Server, LayoutGrid, Eye, Network, Usb, FileKey, Settings, HardDrive,
  } from "@lucide/svelte";
  import type { NodeKind, Protocol } from "../lib/api";

  let { kind, protocol = null, open = false, size = 16 }: { kind: NodeKind; protocol?: Protocol | null; open?: boolean; size?: number } = $props();

  const protocolStyle: Record<string, { icon: typeof Monitor; color: string }> = {
    Rdp: { icon: Monitor, color: "#38bdf8" },
    FreeRdp: { icon: Monitor, color: "#38bdf8" },
    Vnc: { icon: Eye, color: "#a78bfa" },
    Ssh: { icon: TerminalSquare, color: "#3ecf8e" },
    Ssh1: { icon: TerminalSquare, color: "#3ecf8e" },
    OpenSsh: { icon: TerminalSquare, color: "#3ecf8e" },
    Telnet: { icon: Network, color: "#f5b544" },
    TelnetTls: { icon: Network, color: "#f5b544" },
    Rlogin: { icon: Network, color: "#f5b544" },
    Raw: { icon: Cable, color: "#f5b544" },
    Serial: { icon: Usb, color: "#fb923c" },
    LocalShell: { icon: TerminalSquare, color: "#94a3b8" },
    Sftp: { icon: HardDrive, color: "#22d3ee" },
    Http: { icon: Globe, color: "#60a5fa" },
    ExtApp: { icon: AppWindow, color: "#f472b6" },
    Explorer: { icon: FolderTree, color: "#facc15" },
    VMware: { icon: Server, color: "#818cf8" },
    Ica: { icon: Monitor, color: "#2dd4bf" },
  };

  const style = $derived.by(() => {
    if (kind === "connection" || kind === "favorite") {
      const s = protocol ? protocolStyle[protocol] : null;
      return s ?? { icon: Server, color: "var(--text-muted)" };
    }
    if (kind === "credential") return { icon: KeyRound, color: "#f5b544" };
    if (kind === "keyfile") return { icon: FileKey, color: "#f5b544" };
    if (kind === "application") return { icon: AppWindow, color: "#f472b6" };
    if (kind === "folder-favorites") return { icon: Star, color: "#facc15" };
    if (kind === "folder-layouts" || kind === "layout") return { icon: LayoutGrid, color: "var(--text-muted)" };
    if (kind === "settings") return { icon: Settings, color: "var(--text-muted)" };
    if (kind.startsWith("folder")) return { icon: open ? FolderOpen : Folder, color: "var(--text-muted)" };
    return { icon: Server, color: "var(--text-muted)" };
  });
</script>

<span class="icon" style:color={style.color}>
  <style.icon {size} strokeWidth={1.8} />
  {#if kind === "favorite"}<span class="star"><Star size={8} fill="currentColor" strokeWidth={0} /></span>{/if}
</span>

<style>
  .icon {
    position: relative;
    display: inline-flex;
    flex: none;
  }
  .star {
    position: absolute;
    right: -3px;
    bottom: -3px;
    color: #facc15;
    display: inline-flex;
  }
</style>
