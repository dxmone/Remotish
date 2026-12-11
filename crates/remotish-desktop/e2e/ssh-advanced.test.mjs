// Helhetstester för avancerade SSH-, Telnet/TLS- och Rlogin-funktioner (funktionslistan i docs/intern):
// värdnyckeldialogen ("Accept once"/"Accept & save"/avbryt) och varningen för ändrad nyckel, värdnyckel-
// hanteraren, keyboard-interactive med en dialog per fråga (engångskod via PAM), sessionsinformationen,
// protokollspårningen, Telnet/TLS med manuell certifikatkontroll, portforwardens lyssnaradress, filter
// och program samt Rlogin-fönsterstorleken på serverns brådskande 0x80.
//
// Servrar: REMOTISH_TEST_SSH (OpenSSH), REMOTISH_TEST_SSH_OTP och REMOTISH_TEST_TELNET_TLS (containern
// tests/docker/securecrt, se scripts/verify.ps1). Rlogin använder en falsk rlogind (PowerShell utan fönster).

import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { createHmac } from "node:crypto";
import { readFileSync, writeFileSync, existsSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import net from "node:net";
import { withApp, needServer, sleep } from "./harness.mjs";

const ASK = { env: { REMOTISH_HOST_KEYS: "ask", REMOTISH_NO_NATIVE_DIALOGS: "1" } };
const OPTS = { env: { REMOTISH_NO_NATIVE_DIALOGS: "1" } };
const sessionsJs = `window.__TAURI_INTERNALS__.invoke("sessions_list")`;
const vis = (sel) => `[data-testid=pane]:not(.hidden) ${sel}`;

const session = (app, id) => app.invoke("sessions_list").then((l) => l.find((s) => s.id === id));
const waitConnected = (app, id, timeout = 30000) => app.waitFor(`${sessionsJs}.then(l => l.find(s => s.id === ${id})?.connected)`, timeout, `session ${id} ansluten`);
const waitStatus = (app, id, text, timeout = 30000) =>
  app.waitFor(`${sessionsJs}.then(l => (l.find(s => s.id === ${id})?.status ?? "").includes(${JSON.stringify(text)}))`, timeout, `status för ${id} innehåller ${text}`);
const promptShown = (app, kind, timeout = 30000) => app.waitForElement(`[data-testid=ssh-prompt][data-kind=${kind}]`, timeout);
const text = (app, sel) => app.eval(`document.querySelector(${JSON.stringify(sel)})?.textContent ?? ""`);

function sshSettings(ssh, extra = {}) {
  return { protocol: "Ssh", host: ssh[0], port: Number(ssh[1]), username: ssh[2], ...extra };
}

/** TOTP (RFC 6238, SHA-1, 30 s, 6 siffror) som pam_oath i testcontainern. */
function totp(hex) {
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 1000 / 30)));
  const h = createHmac("sha1", Buffer.from(hex, "hex")).update(counter).digest();
  const o = h[19] & 15;
  return String((((h[o] & 0x7f) << 24) | (h[o + 1] << 16) | (h[o + 2] << 8) | h[o + 3]) % 1e6).padStart(6, "0");
}

async function openMenuItem(app, id, testid) {
  await app.contextmenu(vis(`[data-testid=terminal][data-session="${id}"]`), { full: true });
  await app.click(`[data-testid=${testid}]`);
}

test("SSH: värdnyckeldialog (en gång, spara, avbryt), ändrad nyckel och värdnyckelhanteraren", async (t) => {
  const ssh = needServer(t, "REMOTISH_TEST_SSH");
  if (!ssh) return;
  const password = ssh.slice(3).join(",");
  await withApp(t, ASK, async (app) => {
    const knownHosts = join(app.dir, "known_hosts");
    const start = () => app.invoke("term_start", { title: "Värdnyckel", settings: sshSettings(ssh), password });

    // "Godta en gång": ansluter men sparar inget.
    const a = await start();
    await promptShown(app, "host-key");
    assert.equal(await app.eval(`document.querySelector("[data-testid=ssh-prompt]").dataset.changed`), "false");
    const fingerprint = await text(app, "[data-testid=ssh-prompt-fingerprint]");
    assert.match(fingerprint, /^SHA256:/);
    await app.click("[data-testid=ssh-prompt-once]");
    await waitConnected(app, a);
    assert.deepEqual(await app.invoke("host_keys_list"), [], "Accept once sparar inget");
    await app.invoke("session_close", { id: a });

    // "Godta och spara": nyckeln sparas; nästa anslutning frågar inte.
    const b = await start();
    await promptShown(app, "host-key");
    await app.click("[data-testid=ssh-prompt-save]");
    await waitConnected(app, b);
    const keys = await app.invoke("host_keys_list");
    assert.equal(keys.length, 1);
    assert.equal(keys[0].fingerprint, fingerprint);
    await app.invoke("session_close", { id: b });
    const c = await start();
    await waitConnected(app, c);
    assert.equal(await app.eval(`!!document.querySelector("[data-testid=ssh-prompt]")`), false, "ingen fråga för en sparad nyckel");
    await app.invoke("session_close", { id: c });

    // Avbryt: anslutningen stängs.
    writeFileSync(knownHosts, "");
    const d = await start();
    await promptShown(app, "host-key");
    await app.click("[data-testid=ssh-prompt-cancel]");
    await waitStatus(app, d, "godtogs inte");
    await app.invoke("session_close", { id: d });

    // Ändrad nyckel: varningen visar den nya och den sparade nyckeln; avbryt nekar.
    writeFileSync(knownHosts, `${ssh[0].toLowerCase()}:${ssh[1]} ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl\n`);
    const e = await start();
    await promptShown(app, "host-key");
    assert.equal(await app.eval(`document.querySelector("[data-testid=ssh-prompt]").dataset.changed`), "true");
    assert.match(await text(app, "[data-testid=ssh-prompt-warning]"), /säkerhetsintrång/);
    assert.equal(await text(app, "[data-testid=ssh-prompt-fingerprint]"), fingerprint);
    assert.match(await text(app, "[data-testid=ssh-prompt-saved]"), /^SHA256:/);
    assert.notEqual(await text(app, "[data-testid=ssh-prompt-saved]"), fingerprint);
    await app.click("[data-testid=ssh-prompt-cancel]");
    await waitStatus(app, e, "har ändrats");
    await app.invoke("session_close", { id: e });
    // "Godta och spara" ersätter den gamla nyckeln.
    const f = await start();
    await promptShown(app, "host-key");
    await app.click("[data-testid=ssh-prompt-save]");
    await waitConnected(app, f);
    assert.deepEqual((await app.invoke("host_keys_list")).map((k) => k.fingerprint), [fingerprint]);

    // Värdnyckelhanteraren under Inställningar: visa och ta bort.
    await app.eval(`[...document.querySelectorAll("button")].find(b => b.getAttribute("aria-label") === "Inställningar").click()`);
    await app.click("[data-testid=settings-host-keys]");
    await app.waitForElement("[data-testid=host-key]");
    assert.equal(await app.eval(`document.querySelectorAll("[data-testid=host-key]").length`), 1);
    assert.equal(await app.eval(`document.querySelector("[data-testid=host-key]").dataset.port`), String(ssh[1]));
    await app.click("[data-testid=host-key-view]");
    assert.match(await app.eval(`document.querySelector("[data-testid=host-key-text]").value`), /^ssh-\S+ AAAA/);
    // Export: en nyckel i RFC 4716-format och alla som OpenSSH known_hosts.
    const pubFile = join(app.dir, `${ssh[0]}[${ssh[0]}]${ssh[1]}.pub`);
    const khFile = join(app.dir, "export_known_hosts");
    await app.invoke("dialog_test_answers", { answers: [pubFile] });
    await app.click("[data-testid=host-key-export]");
    await app.waitFor(`document.querySelector("[data-testid=host-keys-notice]")?.textContent.includes("Sparad")`, 5000, "export klar");
    assert.match(readFileSync(pubFile, "utf8"), /^---- BEGIN SSH2 PUBLIC KEY ----\nComment: "[^"]+"\n[A-Za-z0-9+/=\n]+---- END SSH2 PUBLIC KEY ----\n$/);
    await app.invoke("dialog_test_answers", { answers: [khFile] });
    await app.click("[data-testid=host-keys-export]");
    await app.waitFor(`document.querySelector("[data-testid=host-keys-notice]")?.textContent.includes("export_known_hosts")`, 5000, "export av alla klar");
    const khLine = readFileSync(khFile, "utf8").trim();
    assert.match(khLine, new RegExp(`^\\[${ssh[0].replace(/\./g, "\\.")}\\]:${ssh[1]} ssh-\\S+ AAAA`));
    await app.click("[data-testid=host-key-delete]");
    await app.waitForElement("[data-testid=host-keys-empty]");
    assert.deepEqual(await app.invoke("host_keys_list"), []);
    assert.equal(readFileSync(knownHosts, "utf8").trim(), "");
    // Import av RFC 4716-filen (värd och port ur filnamnet) och av known_hosts-raden.
    await app.invoke("dialog_test_answers", { answers: [pubFile] });
    await app.click("[data-testid=host-keys-import]");
    await app.waitForElement("[data-testid=host-key]");
    assert.match(await text(app, "[data-testid=host-keys-notice]"), /1 nyckel\/nycklar importerades/);
    assert.deepEqual((await app.invoke("host_keys_list")).map((k) => [k.host, k.port, k.fingerprint]), [[ssh[0].toLowerCase(), Number(ssh[1]), fingerprint]]);
    writeFileSync(khFile, `|1|hash=|x= ssh-ed25519 AAAA\n${khLine.replace(/^\[[^\]]+\]/, "[annan.example]")}\n`);
    await app.invoke("dialog_test_answers", { answers: [khFile] });
    await app.click("[data-testid=host-keys-import]");
    await app.waitFor(`document.querySelectorAll("[data-testid=host-key]").length === 2`, 5000, "två nycklar");
    assert.match(await text(app, "[data-testid=host-keys-notice]"), /1 nyckel\/nycklar importerades \(1 rader hoppades över\)/);
    // Den importerade nyckeln gäller: ingen fråga vid anslutning.
    const g = await start();
    await waitConnected(app, g);
    assert.equal(await app.eval(`!!document.querySelector("[data-testid=ssh-prompt]")`), false);
    await app.click("[data-testid=host-keys-close]");
  });
});

test("SSH: keyboard-interactive med engångskod i dialogen, sessionsinformation och spårning från menyn", async (t) => {
  const otp = needServer(t, "REMOTISH_TEST_SSH_OTP");
  if (!otp) return;
  const [host, port, user, password, secret, container] = otp;
  execFileSync("docker", ["exec", container, "reset-otp"], { windowsHide: true });
  await withApp(t, OPTS, async (app) => {
    const id = await app.invoke("term_start", { title: "OTP", settings: { protocol: "Ssh", host, port: Number(port), username: user }, password });
    // Lösenordsfrågan besvaras med lösenordet; engångskoden frågas i dialogen.
    await promptShown(app, "keyboard-interactive");
    assert.match(await text(app, "[data-testid=ssh-prompt-label]"), /One-time password/);
    assert.equal(await app.eval(`document.querySelectorAll("[data-testid=ssh-prompt-input]").length`), 1);
    assert.equal(await app.eval(`document.querySelector("[data-testid=ssh-prompt-input]").type`), "password", "ekot av: dolt fält");
    await app.fill("[data-testid=ssh-prompt-input]", totp(secret));
    await app.click("[data-testid=ssh-prompt-ok]");
    await waitConnected(app, id);
    await app.invoke("term_input", { id, data: "echo OTP_$((6*7))\r" });
    await app.waitForTerm(id, "OTP_42", 20000);

    // SSH-break (RFC 4335) från ett skript: Screen.SendSpecial("SSH_BREAK"); sshd:s DEBUG-logg visar begäran.
    execFileSync("docker", ["exec", container, "sh", "-c", ": > /var/log/sshd.log"], { windowsHide: true });
    await app.invoke("script_run_source", { name: "break.py", source: 'crt.Screen.SendSpecial("SSH_BREAK")\n', language: "python" });
    const deadline = Date.now() + 15000;
    let log = "";
    while (Date.now() < deadline && !log.includes("req break")) {
      log = execFileSync("docker", ["exec", container, "cat", "/var/log/sshd.log"], { windowsHide: true, encoding: "utf8" });
      await sleep(300);
    }
    assert.match(log, /request break/, "sshd fick break-begäran");

    // Sessionsinformation (snabbmenyn).
    await openMenuItem(app, id, "menu-conn-info");
    await app.waitForElement("[data-testid=conn-info-cipher]");
    assert.equal(await text(app, "[data-testid=conn-info-protocol]"), "SSH2");
    assert.equal(await text(app, "[data-testid=conn-info-auth]"), "keyboard-interactive");
    assert.match(await text(app, "[data-testid=conn-info-ident]"), /^SSH-2\.0-OpenSSH/);
    assert.match(await text(app, "[data-testid=conn-info-fingerprint]"), /^SHA256:/);
    for (const k of ["kex", "hostkey", "cipher", "mac"]) assert.ok((await text(app, `[data-testid=conn-info-${k}]`)).length > 3, k);
    assert.ok(Number(await app.eval(`document.querySelector("[data-testid=conn-info-received]").dataset.bytes`)) > 1000);
    await app.click("[data-testid=conn-info-close]");

    // Protokollspårning från menyn: gäller även den öppna sessionen (fönsterstorlek).
    await openMenuItem(app, id, "menu-trace");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("term_trace_get")`, 5000, "spårning på");
    await app.invoke("term_resize", { id, cols: 101, rows: 33 });
    await app.waitForTerm(id, "[spårning] Kanal: window-change 101x33");
    await app.contextmenu(vis(`[data-testid=terminal][data-session="${id}"]`), { full: true });
    assert.match(await text(app, "[data-testid=menu-trace]"), /Stäng av protokollspårning/);
    await app.click("[data-testid=menu-trace]");
    await app.waitFor(`window.__TAURI_INTERNALS__.invoke("term_trace_get").then(v => !v)`, 5000, "spårning av");
  });
});

test("Telnet/TLS: manuell certifikatkontroll, inloggning och spårning av TLS och Telnet", async (t) => {
  const tls = needServer(t, "REMOTISH_TEST_TELNET_TLS");
  if (!tls) return;
  const [host, port, user, password] = tls;
  await withApp(t, OPTS, async (app) => {
    await app.invoke("term_trace_set", { on: true });
    const settings = { protocol: "TelnetTls", host, port: Number(port), tls_validation: "manual" };
    const id = await app.invoke("term_start", { title: "Telnet/TLS", settings, password: null });
    await promptShown(app, "certificate");
    assert.match(await text(app, "[data-testid=ssh-prompt-problem]"), /utfärdaren/);
    assert.match(await text(app, "[data-testid=ssh-prompt-fingerprint]"), /^([0-9A-F]{2}:){31}[0-9A-F]{2}$/);
    await app.click("[data-testid=ssh-prompt-save]");
    await app.waitForTerm(id, "login:", 20000);
    const shown = await app.termText(id);
    assert.match(shown, /\[spårning\] TLS: TLS 1\.[23]/);
    assert.match(shown, /\[spårning\] RCVD DO TTYPE/);
    assert.match(shown, /\[spårning\] SENT WILL LFLOW/, "Will LFLOW (RFC 1372)");
    await app.invoke("term_input", { id, data: `${user}\r` });
    await app.waitForTerm(id, "assword", 20000);
    await app.invoke("term_input", { id, data: `${password}\r` });
    await sleep(1500);
    await app.invoke("term_input", { id, data: "echo TLS_$((40+2))\r" });
    await app.waitForTerm(id, "TLS_42", 20000);
    const info = await app.invoke("term_conn_info", { id });
    assert.equal(info.protocol, "Telnet/TLS");
    assert.match(info.tlsVersion, /^TLS 1\./);
    assert.equal((await app.invoke("host_keys_list")).filter((k) => k.keyType === "x509-sha256").length, 1, "certifikatet sparades");
    await app.invoke("session_close", { id });

    // Sparat certifikat: ingen fråga. Standardkontrollen nekar det självsignerade certifikatet.
    const again = await app.invoke("term_start", { title: "Telnet/TLS 2", settings, password: null });
    await app.waitForTerm(again, "login:", 20000);
    assert.equal(await app.eval(`!!document.querySelector("[data-testid=ssh-prompt]")`), false);
    const std = await app.invoke("term_start", { title: "Telnet/TLS 3", settings: { ...settings, tls_validation: null }, password: null });
    await waitStatus(app, std, "Certifikatet godkändes inte");
    await app.invoke("term_trace_set", { on: false });
  });
});

test("SSH-portforward: lyssnaradress, filter och program som startas med forwarden", async (t) => {
  const ssh = needServer(t, "REMOTISH_TEST_SSH");
  if (!ssh) return;
  const password = ssh.slice(3).join(",");
  const probe = () => new Promise((r) => { const s = net.createServer(); s.listen(0, "127.0.0.1", () => { const p = s.address().port; s.close(() => r(p)); }); });
  const bindPort = await probe();
  await withApp(t, OPTS, async (app) => {
    const marker = join(app.dir, "forward-app.txt");
    const settings = sshSettings(ssh, {
      port_forwards: [{ Local: { bind_port: bindPort, host: "127.0.0.1", port: 2222 } }],
      ssh: {
        no_shell: true,
        forward_bind_address: "127.0.0.2",
        forward_filter: "allow,127.0.0.3,0 deny,0.0.0.0/0.0.0.0,0",
        forward_applications: [{ port: bindPort, application: "cmd.exe", arguments: `/d /c echo forward %PORT%> "${marker}"` }],
      },
    });
    const id = await app.invoke("term_start", { title: "Forward", settings, password });
    await waitConnected(app, id);
    const banner = (host, localAddress) =>
      new Promise((resolve) => {
        const s = net.connect({ host, port: bindPort, localAddress });
        let got = "";
        s.on("data", (d) => (got += d.toString()));
        s.on("error", (e) => resolve(`fel:${e.code}`));
        s.on("close", () => resolve(got));
        setTimeout(() => s.destroy(), 3000);
      });
    assert.match(await banner("127.0.0.2", "127.0.0.3"), /^SSH-2\.0-/, "tillåten adress når sshd genom tunneln");
    assert.equal(await banner("127.0.0.2", "127.0.0.4"), "", "nekad av filtret: stängs utan data");
    assert.match(await banner("127.0.0.1", "127.0.0.3"), /^fel:ECONNREFUSED/, "lyssnar bara på 127.0.0.2");
    await waitStatus(app, id, "127.0.0.4 nekades av filtret");
    const deadline = Date.now() + 10000;
    while (!existsSync(marker) && Date.now() < deadline) await sleep(200);
    assert.equal(readFileSync(marker, "utf8").trim(), `forward ${bindPort}`);
  });
});

test("Rlogin: fönsterstorleken skickas när servern ber om den (brådskande 0x80) och vid ändring", async (t) => {
  // Falsk rlogind i PowerShell (Node kan inte skicka brådskande data); den svarar med storleken den fick.
  const script = `
$l = [System.Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0); $l.Start()
[Console]::Out.WriteLine($l.LocalEndpoint.Port); [Console]::Out.Flush()
$c = $l.AcceptTcpClient(); $s = $c.Client; $b = New-Object byte[] 1; $zeros = 0
while ($zeros -lt 4) { if ($s.Receive($b) -eq 0) { exit }; if ($b[0] -eq 0) { $zeros++ } }
$null = $s.Send([byte[]](@(0) + [Text.Encoding]::ASCII.GetBytes("rlogind klar\`r\`n")))
Start-Sleep -Milliseconds 500
$null = $s.Send([byte[]](0x80), [Net.Sockets.SocketFlags]::OutOfBand)
while ($true) {
  $m = New-Object byte[] 12; $got = 0
  while ($got -lt 12) { $n = $s.Receive($m, $got, 12 - $got, [Net.Sockets.SocketFlags]::None); if ($n -eq 0) { exit }; $got += $n }
  if ($m[0] -ne 255 -or $m[2] -ne 115) { continue }
  $null = $s.Send([Text.Encoding]::ASCII.GetBytes("SIZE $($m[4]*256+$m[5]) $($m[6]*256+$m[7])\`r\`n"))
}`;
  const file = join(mkdtempSync(join(tmpdir(), "remotish-rlogind-")), "rlogind.ps1");
  writeFileSync(file, script);
  const ps = spawn("powershell.exe", ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", file], { windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  try {
    const port = await new Promise((resolve, reject) => {
      let out = "";
      ps.stdout.on("data", (d) => {
        out += d.toString();
        const m = out.match(/(\d+)\r?\n/);
        if (m) resolve(Number(m[1]));
      });
      ps.on("exit", () => reject(new Error(`rlogind avslutades: ${out}`)));
      setTimeout(() => reject(new Error("rlogind startade inte")), 20000);
    });
    await withApp(t, OPTS, async (app) => {
      const id = await app.invoke("term_start", { title: "Rlogin", settings: { protocol: "Rlogin", host: "127.0.0.1", port, username: "admin" }, password: null });
      await app.waitForTerm(id, "rlogind klar");
      const shown = await app.waitForTerm(id, "SIZE ");
      const [, rows, cols] = shown.match(/SIZE (\d+) (\d+)/);
      assert.ok(Number(rows) > 5 && Number(cols) > 20, `storleken efter begäran: ${rows}x${cols}`);
      await app.invoke("term_resize", { id, cols: 120, rows: 40 });
      await app.waitForTerm(id, "SIZE 40 120");
    });
  } finally {
    ps.kill();
  }
});

test("SSH1: osäkert protokoll med varning, 3DES och lösenord, sessionsinformation", async (t) => {
  const ssh1 = needServer(t, "REMOTISH_TEST_SSH1");
  if (!ssh1) return;
  const [host, port, user, password] = ssh1;
  await withApp(t, OPTS, async (app) => {
    const id = await app.invoke("term_start", { title: "SSH1", settings: { protocol: "Ssh1", host, port: Number(port), username: user, ssh: { ciphers: ["3des"] } }, password });
    await waitConnected(app, id);
    await app.waitForTerm(id, "SSH1 är osäkert");
    await waitStatus(app, id, "osäkert protokoll");
    await app.invoke("term_input", { id, data: "echo SSH1_$((40+2))\r" });
    await app.waitForTerm(id, "SSH1_42", 20000);
    const info = await app.invoke("term_conn_info", { id });
    assert.equal(info.protocol, "SSH1");
    assert.equal(info.cipher, "3des");
    assert.match(info.macClient, /CRC-32/);
    assert.match(info.hostKeyFingerprint, /^MD5:/);
  });
});

// GSSAPI/Kerberos: alternativen i redigeraren sparas, och anslutningen loggar in med
// Kerberos-nyckelutbyte/gssapi-keyex (med delegering) och gssapi-with-mic mot OpenSSH med keytab från Samba-KDC:n (REMOTISH_TEST_GSSAPI, tests/docker/gssapi).
// Datorn är inte med i domänen: Windows SSPI provas först ("Automatisk") och den inbyggda Kerberos-klienten
// med KDC-adressen tar över.
test("SSH GSSAPI/Kerberos: alternativ i redigeraren och inloggning med gssapi-with-mic", async (t) => {
  const gss = needServer(t, "REMOTISH_TEST_GSSAPI");
  if (!gss) return;
  const [host, port, user, principal, password, kdc] = gss;
  const E = "[data-testid=pane]:not(.hidden) ";
  await withApp(t, OPTS, async (app) => {
    await app.click("[data-testid=new-connection]");
    await app.waitForElement(`${E}[data-testid=edit-name]`);
    await app.fill(`${E}[data-testid=edit-name]`, "Kerberos-SSH");
    await app.click(`${E}[data-testid=proto-Ssh]`);
    await app.fill(`${E}[data-testid=edit-host]`, host);
    await app.fill(`${E}[data-testid=edit-port]`, port);
    await app.fill(`${E}[data-testid=edit-username]`, user);
    assert.equal(await app.eval(`!!document.querySelector(${JSON.stringify(`${E}[data-testid=edit-gssapi-options]`)})`), false, "alternativen visas först med GSSAPI ikryssat");
    await app.click(`${E}[data-testid=edit-gssapi]`);
    await app.waitForElement(`${E}[data-testid=edit-gssapi-options]`);
    assert.equal(await app.eval(`document.querySelector(${JSON.stringify(`${E}[data-testid=edit-gssapi-method]`)}).value`), "auto");
    assert.equal(await app.eval(`document.querySelector(${JSON.stringify(`${E}[data-testid=edit-gssapi-delegation]`)}).value`), "none");
    await app.fill(`${E}[data-testid=edit-gssapi-spn]`, "host@$(HOST)");
    await app.fill(`${E}[data-testid=edit-gssapi-principal]`, principal);
    await app.fill(`${E}[data-testid=edit-gssapi-kdc]`, kdc);
    await app.click(`${E}[data-testid=edit-gssapi-keyex]`);
    await app.fill(`${E}[data-testid=edit-gssapi-delegation]`, "full");
    await app.click(`${E}[data-testid=edit-save]`);
    await app.waitFor(`!document.querySelector(${JSON.stringify(`${E}[data-testid=edit-dirty]`)})`, 10000, "sparat");
    const find = (ns) => ns.flatMap((n) => (n.text === "Kerberos-SSH" ? [n] : find(n.children)));
    const node = find(await app.invoke("tree_get"))[0];
    assert.ok(node, "anslutningen finns i trädet");
    const { connection } = await app.invoke("item_get", { id: node.id });
    assert.equal(connection.ssh.gssapi, true);
    assert.equal(connection.ssh.gssapi_method, null);
    assert.equal(connection.ssh.gssapi_spn, "host@$(HOST)");
    assert.equal(connection.ssh.gssapi_principal, principal);
    assert.equal(connection.ssh.gssapi_kdc, kdc);
    assert.equal(connection.ssh.gssapi_keyex, true);
    assert.equal(connection.ssh.gssapi_delegation, "full");

    await app.invoke("term_trace_set", { on: true });
    const id = await app.invoke("term_start", { title: "Kerberos", settings: connection, password });
    await waitConnected(app, id);
    // Kerberos-nyckelutbyte och gssapi-keyex; delegeringen ger en vidarebefordrad TGT på servern.
    await app.waitForTerm(id, "[spårning] Autentiserad (gssapi-keyex (inbyggd Kerberos (sspi-rs)))", 10000);
    assert.match(await app.termText(id), /\[spårning\] Windows SSPI: Kerberos: InitializeSecurityContext: SEC_E_NO_AUTHORITY/, "SSPI provades först");
    const info = await app.invoke("term_conn_info", { id });
    assert.equal(info.authMethod, "gssapi-keyex (inbyggd Kerberos (sspi-rs))");
    assert.match(info.kex, /^gss-.*-toWM5Slw5Ew8Mqkay\+al2g==$/);
    await app.invoke("term_input", { id, data: "echo GSS_$((40+2)) $(whoami)\r" });
    await app.waitForTerm(id, `GSS_42 ${user}`, 20000);
    await app.invoke("term_input", { id, data: "klist\r" });
    await app.waitForTerm(id, `krbtgt/${principal.split("@")[1]}@`, 20000);

    // Utan nyckelutbyte: gssapi-with-mic.
    const mic = await app.invoke("term_start", { title: "Kerberos MIC", settings: { ...connection, ssh: { ...connection.ssh, gssapi_keyex: false } }, password });
    await waitConnected(app, mic);
    await app.waitForTerm(mic, "[spårning] Autentiserad (gssapi-with-mic (inbyggd Kerberos (sspi-rs)))", 10000);
    await app.invoke("session_close", { id: mic });
    await app.invoke("term_trace_set", { on: false });
    await app.invoke("session_close", { id });

    // Fel lösenord: KDC:n nekar och servern tillåter inget annat än GSSAPI.
    const bad = await app.invoke("term_start", { title: "Kerberos fel", settings: connection, password: "Fel!Losenord1" });
    await waitStatus(app, bad, "Autentiseringen misslyckades");
  });
});
