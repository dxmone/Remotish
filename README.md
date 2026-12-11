# Remotish

Anslutningshanterare för Windows som samlar fjärrskrivbord och terminalsessioner i ett och samma program.
Anslutningar organiseras i **miljöer** som kan delas av ett helt team via en gemensam SQL Server-databas, och
öppnas i flikar: SSH, Telnet, seriell port, lokalt skal, RDP och VNC. All logik är skriven i Rust; gränssnittet
är ett modernt webbgränssnitt (Tauri 2 + WebView2, Svelte och xterm.js) som körs lokalt i appen.

> **Den här programvaran är AI-genererad.** Koden är skriven med AI-verktygen Antigravity, Claude och Codex,
> under ledning av Thomas Strömberg. Granska den som du skulle granska vilken annan kod som helst innan du
> använder den i kritiska miljöer.

## Funktioner

- **Miljöer:** lokal miljöfil (SQLite) eller en delad miljö i en **SQL Server-databas** som flera användare
  arbetar mot samtidigt, med behörigheter och ärvda inställningar per användare.
- **Objektträd:** anslutningar, inloggningsuppgifter, externa program och favoriter; mappar, skapa, ändra,
  flytta, ta bort och sök.
- **Inloggningsuppgifter** som egna objekt, länkade från anslutningar. Lösenord skyddas med Windows DPAPI.
- **Terminalsessioner i flikar:** SSH2 (lösenord, nyckel, keyboard-interactive, kontroll av värdnyckel,
  hopp-värdar, lokal/fjärr/dynamisk portforward), Telnet, Raw, seriell port och lokalt skal (ConPTY).
  Xterm-emulering med 256 färger och truecolor.
- **Grafiska sessioner i flikar:** **RDP** (IronRDP i hjälpprocessen `remotish-rdp`) och **VNC**; RDP kan även
  öppnas i Windows egen klient (`mstsc.exe`) med genererad `.rdp`-fil.
- **Skicka till alla sessioner** från ett gemensamt kommandofönster.
- **Sessionslogg** med tidsstämpel per rad.
- **Inloggningsåtgärder** (förväntad text/svar) som körs automatiskt vid anslutning.
- **Skript** i Python (inbäddad tolk) och VBScript (Windows skriptmotor).
- **Filöverföring** med ZMODEM och TFTP.
- **Synkronisering** av anslutningar från Active Directory (LDAP) och KeePass.
- **Snabbanslutning:** `användare@värd:port`, `rdp://värd`, `telnet://värd`, `COM3`.

## Import och kompatibilitet

Remotish kan samarbeta med och ta över data från andra verktyg:

- **Import** av SecureCRT-sessioner (med mappar), `.rdp`-filer och Rocket Remote Desktops miljölista.
- **Rocket Remote Desktop-miljöer:** Remotish kan öppna och använda en befintlig Rocket-databas på SQL Server
  (via databasens egna procedurer och dataformat) eller en Rocket-filmiljö (`settings.json`/`.rde`). Remotish
  läser och skriver de befintliga tabellerna och lämnar okända inställningsblock orörda. Den lokala miljöfilen
  använder samma tabellform.
- **Export** av sessioner som SecureCRT-kompatibel XML.
- **Skript** skrivna mot SecureCRT:s `crt`-skript-API kan köras i Remotish.

Lösenord från andra program dekrypteras aldrig; krypterade fält bevaras orörda.

SecureCRT och VanDyke är varumärken som tillhör VanDyke Software, Inc. Rocket Remote Desktop tillhör sin
respektive ägare. Remotish är ett fristående projekt utan koppling till dessa företag.

## Installation för flera användare (t.ex. RDS-värd)

- Installationsprogrammet (`*-setup.exe`) frågar om Remotish ska installeras för alla användare på datorn eller bara för den som installerar.
- Den valfria sidan **Delad miljö** anger en delad databas, med server (t.ex. `sql01\INST`) och databas. Remotish öppnar den första gången någon startar programmet på datorn, med var och ens Windows-inloggning. Om servern inte svarar inom 5 sekunder, eller om behörighet saknas, startar Remotish med den lokala miljön.
- Valet sparas en gång i `shared-environment.ini`: i `%ProgramData%\Remotish` vid installation för hela datorn och annars i `%APPDATA%\Remotish`. Uppdateringar skriver aldrig över filen.
- Frågan ställs en gång per dator (eller per användare vid installation för bara den som installerar). Lämnas fälten tomma sparas filen med `Skipped=1`, så att frågan inte kommer igen. Uppdateringar inifrån Remotish visar sidan bara om frågan aldrig har ställts, och då som enda sida.
- MSI-paketet installerar alltid för hela datorn och har samma sida. Vid en tyst installation anges valet som egenskaper:

  ```
  msiexec /i Remotish_x64_en-US.msi /qn SHAREDSERVER=sql01\INST SHAREDDATABASE=Miljö SHAREDTRUST=1
  ```

- Filen kan också skapas för hand:

  ```ini
  [SharedEnvironment]
  Server=sql01\INST
  Database=Miljö
  TrustServerCertificate=0
  ```

- Vid installation för hela datorn laddas uppdateringar inte ner automatiskt, eftersom de installeras av en administratör.

## Bygga och köra

```powershell
npm --prefix crates\remotish-desktop\ui ci          # första gången
npm --prefix crates\remotish-desktop\ui run build   # webbgränssnittet (bäddas in i appen)
cargo run --release -p remotish-desktop
```

Kräver Rust 1.100+ (MSVC), Node 22+ (bara för att bygga gränssnittet) och WebView2 (ingår i Windows 11).
Den lokala miljön sparas i `%APPDATA%\Remotish\default.remotish`. Under utveckling kan gränssnittet köras
med Vites utvecklingsserver: `npm --prefix crates\remotish-desktop\ui run dev` och
`cargo run -p remotish-desktop --no-default-features`.

RDP i flik kräver hjälpprocessen: `cargo build --release` i `tools\remotish-rdp` (egen arbetsyta, eftersom
IronRDP och russh låser oförenliga versioner av samma kryptobibliotek). Lägg `remotish-rdp.exe` bredvid
appens körbara fil, eller låt appen hitta den i utvecklingsträdet.

Kortkommandon: **Ctrl+K** sök/snabbanslut, **Ctrl+B** visa/dölj sidopanelen, **Ctrl+Tab** nästa flik,
**Ctrl+Shift+W** stäng flik, **Ctrl+Shift+C/V** kopiera/klistra in i terminalen, **Ctrl+Shift+F** sök i terminalen,
**F11** helskärm i fjärrskrivbord.

Det tidigare gränssnittet i egui (`remotish-app`) finns kvar som referens men ersätts av `remotish-desktop`.

## Verifiera

```powershell
powershell -ExecutionPolicy Bypass -File scripts\verify.ps1 -RocketPassword <lösenord till din test-filmiljö>
```

Skriptet startar testservrarna i Docker (SQL Server, OpenSSH, VNC, RDP, AD, lrzsz), kör alla enhets- och
integrationstester och Clippy, och kör sedan **helhetstesterna** i `crates/remotish-desktop/e2e`: de startar den
riktiga appen och styr gränssnittet via Chrome DevTools Protocol (WebView2 med fjärrfelsökning), utan att röra
skrivbordets mus. `-RocketPassword` behövs bara för kompatibilitetstesterna mot en befintlig filmiljö.

## Dokumentation

- [Arkitektur](docs/arkitektur.md)

## Struktur

| Crate | Ansvar |
|---|---|
| `remotish-core` | Datamodell, ändringslogg, inställningar, DPAPI |
| `remotish-store-local` | Lokal miljö (SQLite) |
| `remotish-store-rocket-sql` | Miljö i SQL Server-databas (Rocket-kompatibelt format) |
| `remotish-store-rocket-file` | Krypterad filmiljö (`settings.json`/`.rde`, Rocket-kompatibelt format) |
| `tools/remotish-rdp` | RDP-hjälpprocess (IronRDP), egen arbetsyta |
| `remotish-import` | Import av sessioner, `.rdp`-filer och miljölistor (se *Import och kompatibilitet*) |
| `remotish-session` | SSH, Telnet, seriell, lokalt skal, RDP-start, skicka till alla |
| `remotish-term` | Terminalemulator (används för skript, inloggningsåtgärder och terminalsvar) |
| `remotish-transfer` | ZMODEM och TFTP |
| `remotish-sync` | Synk från AD (LDAP) och KeePass |
| `remotish-pyscript` | Skript: Python (inbäddad) och VBScript (Windows motor) |
| `remotish-desktop` | **Skrivbordsappen**: Tauri 2-backend (`src/`), webbgränssnitt (`ui/`), helhetstester (`e2e/`) |
| `remotish-app` | Tidigare skrivbordsapp (egui), ersatt av `remotish-desktop` |

## Om projektet

- **Webbplats:** [ishstack.stcloud.se](https://ishstack.stcloud.se)
- **Källkod:** <https://github.com/dxmone/Remotish>
- **Upphovsman:** Thomas Strömberg with AI Antigravity, Claude and Codex

**Den här programvaran är AI-genererad.** Koden har skrivits med AI-verktygen Antigravity, Claude och Codex.
