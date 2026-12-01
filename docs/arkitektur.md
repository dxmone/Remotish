# Remotish – arkitektur

Remotish är en anslutningshanterare för Windows: miljöer med delad databas, behörigheter och inloggningsuppgifter,
kombinerat med terminal- och fjärrskrivbordssessioner i flikar (multi-send, skript, portforward, seriell konsol).
All logik är skriven i Rust; skrivbordsappen är byggd med Tauri 2 och ett Svelte-gränssnitt.

## Principer

- **Miljöbaserad datamodell.** En miljö består av ett objektträd (`Items`), egenskapsblock (`ItemProperties`)
  och arv per användare. Samma modell används för den lokala miljöfilen och för delade miljöer på SQL Server.
- **Öppna specifikationer.** Protokoll implementeras från öppna specar (RDP: Microsoft Open Specifications;
  SSH: RFC 4250–4256).
- **Inga främmande lösenord dekrypteras.** Krypterade fält från andra program bevaras orörda.

## Crates

| Crate | Ansvar |
|---|---|
| `remotish-core` | Datamodell: `Environment`, `Item`, `NodeType`, `Protocol`, `PropertyBlock`, trädbygge, `Store`-trait |
| `remotish-store-local` | Remotish egen lokala miljö (SQLite) |
| `remotish-store-rocket-sql` | Miljö på Microsoft SQL Server (tiberius), alla autentiseringstyper |
| `remotish-store-rocket-file` | Krypterad filmiljö (`settings.json`/`.rde`) |
| `remotish-import` | Import av sessioner, miljölistor och `.rdp`-filer |
| `remotish-session` | SSH2 (russh), Telnet, seriell, lokalt skal, RDP-start, skicka till alla |
| `remotish-term` | Terminalemulering (VT/xterm via `vte`) |
| `remotish-transfer` | ZMODEM och TFTP |
| `remotish-sync` | Synk från AD (LDAP) och KeePass |
| `remotish-pyscript` | Skript: Python (inbäddad) och VBScript |
| `tools/remotish-rdp` | RDP-klient i egen hjälpprocess (IronRDP) |
| `remotish-desktop` | Skrivbordsappen: Tauri 2-backend, Svelte-gränssnitt, helhetstester via CDP |
| `remotish-app` | Tidigare skrivbordsapp (egui), ersatt av `remotish-desktop` |

## Kompatibilitet med andra format

Kompatibilitetsdelarna är avgränsade till egna crates och verktyg:

- **`remotish-store-rocket-sql`** öppnar och skriver en befintlig Rocket Remote Desktop-databas på SQL Server via
  databasens egna stored procedures och dataformat. Okända inställningsblock lämnas orörda.
- **`remotish-store-rocket-file`** läser och skriver Rocket Remote Desktops krypterade filmiljö
  (`settings.json`/`.rde`). Den lokala miljöfilen i `remotish-store-local` använder samma tabellform.
- **`remotish-import`** importerar SecureCRT-sessioner (med mappar), Rockets `environments.json` och `.rdp`-filer.
- **`remotish-pyscript`** erbjuder ett skript-API som är kompatibelt med SecureCRT:s `crt`-objekt.
- **`scripts/extract-rocket-schema.ps1`** och **`tools/rocket-verify`** används för att ta fram databasschemat och
  kontrollera att filer och databaser som Remotish skriver går att öppna i originalprogrammet.

## Verifiering

`scripts/verify.ps1` startar testservrarna i Docker (SQL Server, OpenSSH, VNC, RDP, AD m.fl.), kör enhets- och
integrationstester samt Clippy, och därefter helhetstesterna i `crates/remotish-desktop/e2e`, som styr den riktiga
appen via Chrome DevTools Protocol. Kompatibilitetstesterna läser och skriver en databasmiljö på SQL Server i Docker
och kontrollerar att samma träd syns åt båda hållen.
