; Remotish: tillägg i installationsprogrammet (NSIS, bundle.windows.nsis.installerHooks).
;
; Delad miljö: sidan "Delad miljö (valfritt)" (i installer/installer.nsi, Tauris mall med
; sidan tillagd) frågar efter en databas som Remotish öppnar första gången någon startar
; programmet på datorn. Den sparas i shared-environment.ini, i ProgramData\Remotish vid en
; installation för hela datorn och annars i AppData\Remotish. Finns filen redan visas sidan
; inte och filen skrivs inte över (inte heller vid uppdatering). Lämnas fälten tomma skrivs filen
; med bara Skipped=1, så att frågan bara ställs en gång. Uppdateringar inifrån Remotish kör
; installern passivt (/P) och visar sidan bara med /ASKSHARED, som Remotish skickar när ingen fil
; finns (src/updater.rs). Se src/shared_env.rs.

!include nsDialogs.nsh

!define SHAREDENV_TITLE "Delad miljö (valfritt)"
!define SHAREDENV_SUBTITLE "Databasen som Remotish öppnar första gången"
!define SHAREDENV_INTRO "Ange en delad databas som Remotish ska ansluta till när någon startar programmet på den här datorn för första gången. Lämna fälten tomma för att hoppa över."
!define SHAREDENV_SERVER "Server (t.ex. sql01\INST):"
!define SHAREDENV_DATABASE "Databas:"
!define SHAREDENV_TRUST "Lita på serverns certifikat"
!define SHAREDENV_NOTE "Inloggningen sker med var och ens Windows-inloggning. Den som saknar behörighet, eller om databasen inte svarar, får den lokala miljön. Valet sparas en gång och ändras inte vid uppdateringar."
!define SHAREDENV_MISSING_DB "Ange databasens namn, eller töm fältet Server för att hoppa över."
!define SHAREDENV_MISSING_SERVER "Ange servern, eller töm fältet Databas för att hoppa över."

!macro NSIS_HOOK_POSTINSTALL
  ${If} $SharedEnvServer != ""
  ${AndIf} $SharedEnvDatabase != ""
    Call SharedEnvDir
    ${IfNot} ${FileExists} "$R9\shared-environment.ini"
      CreateDirectory "$R9"
      WriteINIStr "$R9\shared-environment.ini" "SharedEnvironment" "Server" "$SharedEnvServer"
      WriteINIStr "$R9\shared-environment.ini" "SharedEnvironment" "Database" "$SharedEnvDatabase"
      ${If} $SharedEnvTrust == ${BST_CHECKED}
        WriteINIStr "$R9\shared-environment.ini" "SharedEnvironment" "TrustServerCertificate" "1"
      ${Else}
        WriteINIStr "$R9\shared-environment.ini" "SharedEnvironment" "TrustServerCertificate" "0"
      ${EndIf}
    ${EndIf}
  ${ElseIf} $SharedEnvShown = 1
    ; Frågan besvarades utan databas: filen med Skipped=1 (utan server och databas) visar att den har ställts,
    ; så att den inte kommer igen vid uppdateringar. Remotish ignorerar filen.
    Call SharedEnvDir
    ${IfNot} ${FileExists} "$R9\shared-environment.ini"
      CreateDirectory "$R9"
      WriteINIStr "$R9\shared-environment.ini" "SharedEnvironment" "Skipped" "1"
    ${EndIf}
  ${EndIf}
!macroend
