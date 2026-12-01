// Trädets snabbmeny för sessionsmallar och XML-export: "Använd som Default-session" och export av sessioner
// som XML (SecureCRT-kompatibel).

import { FileCode, LayoutTemplate } from "@lucide/svelte";
import type { MenuItem } from "../components/ContextMenu.svelte";
import type { TreeNode } from "./api";
import { dataApi } from "./api-data";
import { crtApi } from "./api-crt";
import { app } from "./state.svelte";

/** Exporterar valda anslutningar/mappar till en XML-fil som användaren väljer. */
export async function exportXml(ids: string[], name: string) {
  const file = `${name.replace(/[\\/:*?"<>|]+/g, "_") || "sessioner"}.xml`;
  const [path] = (await app.run(() => dataApi.pick({ mode: "save", title: "Exportera inställningar (SecureCRT-XML)", filters: [["XML", ["xml"]]], fileName: file }))) ?? [];
  if (!path) return;
  const n = await app.run(() => crtApi.xmlExport(ids, path));
  if (n !== undefined) app.toast(`Exporterade ${n} ${n === 1 ? "session" : "sessioner"} till ${path} (utan lösenord)`, "success");
}

export function crtTreeItems(n: TreeNode): MenuItem[] {
  const isConn = n.kind === "connection";
  const isFolder = n.kind === "folder-connections";
  if (!isConn && !isFolder) return [];
  const blocked = !(app.rights?.exportImport ?? true) || !n.rights.read;
  const items: MenuItem[] = ["separator", { label: "Exportera inställningar (XML)…", icon: FileCode, disabled: blocked, testid: "menu-export-xml", action: () => exportXml([n.id], n.text) }];
  if (isConn)
    items.push({
      label: "Använd som Default-session",
      icon: LayoutTemplate,
      disabled: !n.rights.read,
      testid: "menu-default-session",
      action: async () => {
        const ok = await app.run(() => crtApi.defaultSessionFromItem(n.id));
        if (ok !== undefined) app.toast(`${n.text} är nu mall för nya sessioner (Default-session)`, "success");
      },
    });
  return items;
}
