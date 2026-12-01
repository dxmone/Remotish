// Register över fliktyper. Varje område lägger till sin vy här; App.svelte renderar fliken
// med komponenten och skickar `tab`, `active` och flikens `props`.

import type { Component } from "svelte";
import type { Tab } from "./state.svelte";
import Home from "../components/Home.svelte";
import TerminalTab from "../components/TerminalTab.svelte";
import RemoteTab from "../components/remote/RemoteTab.svelte";
import ItemEditor from "../components/data/ItemEditor.svelte";
import SettingsView from "../components/data/SettingsView.svelte";
import LogsView from "../components/data/LogsView.svelte";
import SftpTab from "../components/term/SftpTab.svelte";
import ScriptsPage from "../components/term/ScriptsPage.svelte";
import TransferPage from "../components/term/TransferPage.svelte";

export type ViewProps = { tab: Tab; active: boolean } & Record<string, unknown>;

export const views: Record<string, Component<any>> = {
  home: Home,
  terminal: TerminalTab,
  remote: RemoteTab,
  item: ItemEditor,
  settings: SettingsView,
  logs: LogsView,
  sftp: SftpTab,
  scripts: ScriptsPage,
  transfer: TransferPage,
};
