# russh 0.65.4 – Remotish ändringar

Källa: crates.io `russh` 0.65.4 (samma version och checksumma som i `Cargo.lock` före vendringen,
`569d8c45e20c123af2fc5ecb4803fde0a98572449ba4c24ed97741d7b02fedf7`), upphovsrätt russh-författarna,
<https://github.com/warp-tech/russh>. Licens: **Apache-2.0** (fältet `license` i `Cargo.toml`). Paketet
på crates.io innehåller ingen licensfil, så ingen fanns att behålla; licenstexten finns i
upstream-förrådet och på <https://www.apache.org/licenses/LICENSE-2.0>. Ändrade filer är markerade
nedan (Apache-2.0 §4b) och med kommentaren "Remotish-tillägg" i koden.

Arbetsytan använder kopian via `[patch.crates-io] russh = { path = "vendor/russh" }` i rotens
`Cargo.toml`; katalogen är undantagen ur arbetsytan (`exclude`), så den byggs men lintas inte med
`cargo clippy --workspace`. Hela ändringen finns som `REMOTISH-PATCH.diff` (mot det opackade paketet).
Inget annat än nedanstående har ändrats; `Cargo.lock` i paketet togs bort (arbetsytans lås gäller).

## 1. Publickey med egen algoritm och nyckelblob (X.509, RFC 6187)

russh kan bara skicka SSH-nycklar och OpenSSH-certifikat i `publickey`. För SecureCRT:s
X.509-inloggning (certifikat på smartkort/token eller i Windows certifikatarkiv) behövs
`x509v3-rsa2048-sha256`, `x509v3-ecdsa-sha2-nistp256/384/521`, `x509v3-ssh-ed25519` (RFC 6187) och
det äldre `x509v3-sign-rsa`, där nyckelbloben är en certifikatkedja och signaturens namn skiljer sig.

- `src/auth.rs`: ny variant `Method::FutureRawPublicKey { algorithm, blob, key, hash_alg }` (och
  dess `Debug`).
- `src/client/encrypted.rs`: `write_auth_request` skriver förfrågan (probe) med `algorithm` och `blob`;
  vid `USERAUTH_PK_OK` byggs datat att signera med den nya `client_make_to_sign_raw` och skickas till
  signeraren som för `FuturePublicKey` (`Reply::SignRequest` med `key`).
- `src/client/mod.rs`: ny `Handle::authenticate_raw_publickey_with(user, algorithm, blob, key,
  hash_alg, signer)`. Den befintliga `authenticate_publickey_with` och den nya delar slingan
  `authenticate_future_with` (oförändrad logik, bara utbruten).

Kodningen av blob och signatur (signerarens namn i signaturen) ligger i Remotish
(`crates/remotish-session/src/x509.rs`, `pkcs11.rs`), inte i russh.

## 2. Kanalbegäran "break" (RFC 4335)

- `src/channels/mod.rs`: `ChannelMsg::Break { break_length }` och `send_break(break_length)` på
  `Channel` och `ChannelWriteHalf`.
- `src/client/mod.rs`: meddelandet skickas vidare till sessionen.
- `src/client/session.rs`: `Session::send_break` skriver `SSH_MSG_CHANNEL_REQUEST "break"`,
  `want reply` = falskt, `uint32` längd i millisekunder.

## 3. X.509-värdnycklar för klienten (RFC 6187)

- `src/x509_host.rs` (ny fil): tolkar värdnyckelbloben (`string algoritm, uint32 antal, string
  certifikat…` eller, för `x509v3-sign-rsa`, bara DER), certifikatets SubjectPublicKeyInfo (RSA, EC
  P-256/384/521) och signaturen (`rsa2048-sha256`, `ssh-rsa`/`x509v3-sign-rsa` = SHA-1, ECDSA som
  RFC 5656).
- `src/negotiation.rs`: `Preferred::x509_host_keys` (tomt som standard) erbjuds först i klientens
  KEXINIT och väljs före vanliga nycklar; `Names::x509_host_key` (förhandlat namn) och
  `Names::x509_host_chain` (kedjan efter utbytet).
- `src/client/kex.rs`: vid X.509-värdnyckel används certifikatets nyckel och X.509-signaturen;
  kontrollen att signaturen har den förhandlade algoritmens namn gäller bara vanliga nycklar.
- `src/client/mod.rs`: ny `Handler::check_server_x509(chain, key)` (standard: neka) anropas i stället
  för `check_server_key` när servern visade ett X.509-värdcertifikat.
- `src/lib_inner.rs`: `mod x509_host`.

Kontrollen av kedjan mot en CA (sessionens `host_ca_file` eller den globala i inställningarna) och
reservvägen via kända värdar/dialogen ligger i Remotish (`ssh.rs`, `tls.rs`).

## 4. GSSAPI-nyckelutbyte och `gssapi-keyex` (RFC 4462, RFC 8732)

russh 0.65.4 har `gssapi-with-mic` men inte GSS-nyckelutbytet. Tillägget är bara för klienten och bara
för Kerberos V5 (namnens suffix `toWM5Slw5Ew8Mqkay+al2g==` = base64(MD5(DER-OID))); själva GSS-API-
kontexten ligger i programmet (Remotish: Windows SSPI eller sspi-rs, `crates/remotish-session/src/gss.rs`).

- `src/gss_kex.rs` (ny fil): `GssKexContext` (`init`, `step`, `verify_mic`, `get_mic`, synkrona anrop),
  den delade `GssKex`, `GSS_KRB5_KEXES` och `is_gss_kex`.
- `src/kex/mod.rs`: namnen `gss-curve25519-sha256-…`, `gss-nistp256-sha256-…`, `gss-group16-sha512-…` och
  `gss-group14-sha256-…` med samma algoritmer som `curve25519-sha256`, `ecdh-sha2-nistp256`,
  `diffie-hellman-group16-sha512` och `diffie-hellman-group14-sha256` (utbytets hash och nycklar är
  desamma; bara meddelandena skiljer sig).
- `src/msg.rs`: `KEXGSS_INIT/CONTINUE/COMPLETE/HOSTKEY/ERROR` (30–34) och serverns ordning för strikt
  nyckelutbyte (`KEXINIT, [KEXGSS_HOSTKEY,] KEXGSS_COMPLETE, NEWKEYS`).
- `src/client/kex.rs`: tillståndet `WaitingForGss`: `KEXGSS_INIT` (första token och e/Q_C), sedan
  `KEXGSS_HOSTKEY` (sparas), `KEXGSS_CONTINUE` (nästa token), `KEXGSS_ERROR` (fel) och `KEXGSS_COMPLETE`
  (f/Q_S, serverns MIC, sista token). Hashen räknas med K_S = värdnyckeln eller en tom sträng och MIC:en
  kontrolleras med `verify_mic` innan NEWKEYS. `WaitingForNewKeys::server_host_key` är `Option`: utan
  värdnyckel görs ingen värdnyckelkontroll (servern är autentiserad av Kerberos), med värdnyckel går den
  till `Handler::check_server_key` som vanligt. `kexinit` tar bort `gss-*` utan GSS-kontext och vid
  omförhandling (kontexten används en gång; servern erbjuder också vanliga nyckelutbyten).
- `src/client/mod.rs`: `Config::gss_kex` och `Handle::authenticate_gssapi_keyex(user, kex)`.
- `src/auth.rs`, `src/client/encrypted.rs`: `Method::GssapiKeyex { kex }`; inloggningen skickar
  `string mic` där MIC:en räknas över (session-id, 50, användare, "ssh-connection", "gssapi-keyex").
- `src/lib_inner.rs`: `pub mod gss_kex`, `GssKex`/`GssKexContext` exporteras och `Error::GssKex(String)`.

Inte byggt: `gss-gex-sha1-*`, `gss-group1/14-sha1-*` (SHA-1) och serversidan.

## Tester

- `crates/remotish-session/tests/x509_pkixssh.rs` – mot PKIX-SSH 20.1 byggd från källkod
  (`tests/docker/pkixssh`): RFC 6187 RSA/ECDSA P-256/P-384 och `x509v3-sign-rsa` från SoftHSM2-token,
  ECDSA P-256 från `CurrentUser\My`; `x509_host_certificates_from_pkixssh` (RSA- och ECDSA-värdcertifikat från
  test-CA:n, fel CA nekas, utan CA dialogen för certifikatets nyckel).
- `crates/remotish-session/tests/securecrt_dialogs.rs::ssh_break_request_reaches_openssh` – OpenSSH:s
  DEBUG-logg visar `request break`; `securecrt-ssh.test.mjs` skickar `SSH_BREAK` från ett skript.
- `crates/remotish-session/tests/gssapi_kerberos.rs::gssapi_keyex_with_builtin_kerberos` och
  `::gssapi_delegation_forwards_tgt` – mot Debians OpenSSH 10.0 med `GSSAPIKeyExchange yes`
  (`tests/docker/gssapi`): GSS-nyckelutbyte, `gssapi-keyex`, delegerad TGT; `securecrt-ssh.test.mjs ›
  SSH GSSAPI/Kerberos`.

## Uppgradering

Ny russh-version: packa upp den nya versionen här, applicera `REMOTISH-PATCH.diff` (eller gör om
ändringarna ovan), uppdatera versionen i den här filen och kör testerna ovan.
