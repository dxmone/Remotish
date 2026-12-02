# Remotish

Webbplats: ishstack.stcloud.se · Källkod: https://github.com/dxmone/Remoteish (privat nu, blir publik) ·
Upphovsman: Thomas Strömberg with AI Antigravity, Claude and Codex. Programmet är AI-genererat och det ska framgå tydligt (Om-rutan, README).

## Inga produktnamn utanför import

Nämn aldrig SecureCRT, VanDyke eller Rocket Remote Desktop/Rocket i kod, kommentarer, gränssnitt, tester eller
dokumentation, utom i import-/kompatibilitetsdelarna: import av sessioner/miljöer, SecureCRT-kompatibel XML-export,
läsning/skrivning av en Rocket-databas eller Rocket-miljöfil (tabell-, fält- och formatnamn), samt
`crates/remotish-store-rocket-*`, `crates/remotish-import` och `tools/rocket-verify`. Skript-API:t `crt.*` behålls
men kallas "crt-skript-API" i text. Produktanalyser ligger i `docs/intern/` (gitignorerad) och ska inte publiceras.

## Release

- Höj versionen vid varje release (installer/bygge som lämnas ut), minst patch-nivån: 0.1.0 → 0.1.1 → 0.1.2 … Bygg aldrig en ny installer med samma versionsnummer som en tidigare.
- Versionen står på tre ställen som ska hållas lika:
  - `Cargo.toml` (`[workspace.package] version`, alla crates ärver den)
  - `crates/remotish-desktop/tauri.conf.json` (`version`, styr installerns namn och versionen som visas i appen)
  - `crates/remotish-desktop/ui/package.json` (`version`; kör `npm install` i `ui` så att `package-lock.json` följer med)
- Bygg först RDP-hjälpprocessen: `cargo build --release` i `tools/remotish-rdp`. Installern packar med
  `tools/remotish-rdp/target/release/remotish-rdp.exe` (`bundle.resources` i `tauri.conf.json`) bredvid appen; saknas
  den öppnas RDP i mstsc i eget fönster i stället för i en flik.
- Bygg installern från `crates/remotish-desktop`: `npm --prefix ui run build`, sedan `npx @tauri-apps/cli@2 build --config '{"build":{"beforeBuildCommand":""}}'`. Filerna hamnar i `target/release/bundle/{nsis,msi}`.
