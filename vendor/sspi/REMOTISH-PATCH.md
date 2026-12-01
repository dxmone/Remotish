# sspi 0.23.0 och picky 7.0.0-rc.26 – Remotish ändringar

Källa: crates.io `sspi` 0.23.0 (Devolutions sspi-rs, <https://github.com/devolutions/sspi-rs>) och `picky`
7.0.0-rc.26 (<https://github.com/Devolutions/picky-rs>), upphovsrätt Devolutions Inc. m.fl. Licens: **MIT OR
Apache-2.0**; licensfilerna (`LICENSE-MIT`, `LICENSE-APACHE`) finns kvar i båda katalogerna. Ändrade filer är
listade nedan och hela ändringen finns som `REMOTISH-PATCH.diff` i respektive katalog (mot det opackade
paketet). `Cargo.lock` i paketen togs bort (arbetsytans lås gäller).

Arbetsytan använder kopiorna via `[patch.crates-io] sspi = { path = "vendor/sspi" }` och
`picky = { path = "vendor/picky" }` i rotens `Cargo.toml`; katalogerna är undantagna ur arbetsytan
(`exclude`), så de byggs men lintas inte med `cargo clippy --workspace`.

## Varför

Remotish använder sspi-rs (med ändringarna nedan) till

- den inbyggda Kerberos-klienten för SSH `gssapi-with-mic` på datorer utanför domänen
  (`crates/remotish-session/src/gss.rs`, `BuiltinKerberos`): Windows SSPI hittar ingen KDC utan domän eller
  maskinvida inställningar (`ksetup`, administratör), sspi-rs tar en uttrycklig KDC-adress;
- NTLM-serversidan i testet av Telnet-NTLM (`crates/remotish-session/tests/telnet_ntlm.rs`).

sspi 0.23.x och picky 7.0.0-rc.26 låser `rsa = "=0.10.0-rc.18"` och `pkcs1 = "=0.8.0-rc.4"`. russh 0.65.4
använder `rsa` 0.10.0 och `pkcs1` 0.8.0, och Cargo tillåter bara en semver-kompatibel version av varje, så
beroendena går inte att lösa ihop. Ändringen släpper låsningen till de slutliga versionerna.

## Ändringar

### sspi (`vendor/sspi`)

- `Cargo.toml`: `rsa` `=0.10.0-rc.18` → `0.10.0`; `pkcs1` (bara macOS/iOS) `=0.8.0-rc.4` → `0.8.0`.
- Delegering av inloggningsuppgifter i Kerberos-klienten (SecureCRT "Delegation: Full/Limited"; sspi-rs
  stängde tidigare av `GSS_C_DELEG_FLAG` eftersom KRB-CRED saknades):
  - `src/kerberos/client/forward.rs` (ny fil): KRB-CRED (RFC 4120 5.8) med den vidarebefordrade TGT:n;
    `EncKrbCredPart` med en `KrbCredInfo` (nyckel, klient, flaggor, tider, tjänst ur TGS-REP:s krypterade
    del) krypteras med tjänstebiljettens sessionsnyckel, nyckelanvändning 14. DER-kodas för hand
    (picky-krb har inga KRB-CRED-typer).
  - `src/kerberos/client/mod.rs`: med `ClientRequestFlags::DELEGATE` (AS-REQ med FORWARDABLE som förut)
    görs efter tjänstebiljetten en TGS-REQ för `krbtgt/REALM` med FORWARDED; KRB-CRED läggs i
    autentiserarens checksumma och `GSS_C_DELEG_FLAG` behålls. Nekar KDC:n eller går det inte att bygga
    KRB-CRED stängs delegeringen av som förut (varning i loggen).
  - `src/kerberos/client/generators.rs`: `ChecksumValues::set_delegation` (DlgOpt = 1, Dlgth, KRB-CRED efter
    de 24 första byten, RFC 4121 4.1.1) och FORWARDED i TGS-REQ för `krbtgt/` med `DELEGATE`.

### picky (`vendor/picky`)

- `Cargo.toml`: `rsa` `=0.10.0-rc.18` → `0.10.0` med funktionen `pkcs1v15` (i 0.10.0 ligger modulen
  `rsa::pkcs1v15` bakom en egen funktion); `pkcs1` `=0.8.0-rc.4` → `0.8.0`.
- `src/key/mod.rs` (`PrivateKey::generate_rsa`): `RsaPrivateKey::primes()` ger i rsa 0.10.0
  `&[Odd<BoxedUint>]` i stället för `&[BoxedUint]`; primtalen kopieras till en `Vec<BoxedUint>` före
  `from_rsa_components`. Samma värden, bara typen.

Byggvarningar om föråldrade typnamn (`RsaPrivateKey`/`RsaPublicKey`) i picky är kvar; de påverkar inte
Remotish.

## Tester

- `crates/remotish-session/tests/gssapi_kerberos.rs` – Kerberos mot Samba-KDC:n (AS/TGS med lösenord,
  AP-REQ/AP-REP och MIC) mot OpenSSH i `tests/docker/gssapi`.
- `crates/remotish-session/tests/gssapi_kerberos.rs::gssapi_delegation_forwards_tgt` – delegerad TGT till
  OpenSSH (gssapi-with-mic och gssapi-keyex); `klist` i sessionen visar `krbtgt/ROCKETAD.LOCALHOST`.
- `crates/remotish-session/tests/telnet_ntlm.rs` – sspi-rs NTLM-server (`Ntlm::accept_security_context`)
  mot Windows SSPI som klient.

## Uppgradering

När sspi-rs och picky släpps med `rsa` 0.10.0 (eller senare) och utan låsta förhandsversioner: ta bort
katalogerna och raderna under `[patch.crates-io]`, höj versionen i `crates/remotish-session/Cargo.toml` och
kör testerna ovan. Annars: packa upp de nya versionerna här, gör om ändringarna ovan och uppdatera filen.
