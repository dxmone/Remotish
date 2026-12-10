// En liten FTP-server för testerna (bara 127.0.0.1): inloggning, PWD/CWD, PASV/EPSV, MLSD/LIST,
// RETR/STOR, SIZE, MKD/RMD/DELE och RNFR/RNTO mot en mapp på disken. Ingen TLS.
import net from "node:net";
import { readdirSync, statSync, createReadStream, createWriteStream, mkdirSync, rmdirSync, unlinkSync, renameSync } from "node:fs";
import { join, posix } from "node:path";

export async function ftpServer(root, { user = "test", pass = "hemligt" } = {}) {
  const log = [];
  const server = net.createServer((c) => {
    let cwd = "/";
    let authed = false;
    let pendingUser = "";
    let passive = null;
    let renameFrom = null;
    const send = (line) => c.write(line + "\r\n");
    const real = (p) => join(root, ...posix.resolve(cwd, p || ".").split("/").filter(Boolean));
    const dataConn = () =>
      new Promise((resolve) => {
        const p = passive;
        passive = null;
        if (!p) return resolve(null);
        if (p.socket) return resolve(p.socket);
        p.waiter = resolve;
      });
    const openPassive = async () => {
      const ps = { socket: null, waiter: null };
      const srv = net.createServer((d) => {
        srv.close();
        d.on("error", () => {});
        if (ps.waiter) ps.waiter(d);
        else ps.socket = d;
      });
      await new Promise((r) => srv.listen(0, "127.0.0.1", r));
      passive = ps;
      return srv.address().port;
    };
    const mlsd = (dir) =>
      readdirSync(dir).map((n) => {
        const st = statSync(join(dir, n));
        const t = st.mtime.toISOString().replace(/[-:T]/g, "").slice(0, 14);
        return `type=${st.isDirectory() ? "dir" : "file"};size=${st.isDirectory() ? 0 : st.size};modify=${t}; ${n}`;
      });
    c.on("error", () => {});
    send("220 Remotish testserver");
    let buf = "";
    c.on("data", async (chunk) => {
      buf += chunk.toString("utf8");
      let i;
      while ((i = buf.indexOf("\r\n")) >= 0) {
        const line = buf.slice(0, i);
        buf = buf.slice(i + 2);
        const sp = line.indexOf(" ");
        const cmd = (sp < 0 ? line : line.slice(0, sp)).toUpperCase();
        const arg = sp < 0 ? "" : line.slice(sp + 1);
        log.push(cmd === "PASS" ? "PASS ***" : line);
        try {
          await handle(cmd, arg);
        } catch (e) {
          send(`550 ${e.message}`);
        }
      }
    });
    async function handle(cmd, arg) {
      if (cmd === "USER") return (pendingUser = arg), send("331 Lösenord");
      if (cmd === "PASS") {
        if (pendingUser === user && arg === pass) return (authed = true), send("230 Inloggad");
        return send("530 Fel inloggning");
      }
      if (cmd === "QUIT") return send("221 Hej då"), c.end();
      if (!authed) return send("530 Logga in först");
      switch (cmd) {
        case "TYPE":
        case "OPTS":
        case "NOOP":
          return send("200 OK");
        case "FEAT":
          return send("211-Features"), send(" MLSD"), send(" SIZE"), send(" EPSV"), send("211 End");
        case "PWD":
          return send(`257 "${cwd}"`);
        case "CWD":
          if (!statSync(real(arg)).isDirectory()) throw new Error("Ingen mapp");
          cwd = posix.resolve(cwd, arg);
          return send("250 OK");
        case "PASV": {
          const p = await openPassive();
          return send(`227 Entering Passive Mode (127,0,0,1,${p >> 8},${p & 255})`);
        }
        case "EPSV": {
          const p = await openPassive();
          return send(`229 Entering Extended Passive Mode (|||${p}|)`);
        }
        case "SIZE":
          return send(`213 ${statSync(real(arg)).size}`);
        case "MLSD":
        case "LIST": {
          const lines = cmd === "MLSD" ? mlsd(real(arg)) : readdirSync(real(arg)).map((n) => {
            const st = statSync(join(real(arg), n));
            return `${st.isDirectory() ? "d" : "-"}rw-r--r-- 1 u g ${st.size} Jan 01 12:00 ${n}`;
          });
          send("150 Lista");
          const d = await dataConn();
          d.end(lines.map((l) => l + "\r\n").join(""), () => send("226 Klart"));
          return;
        }
        case "RETR": {
          const f = real(arg);
          statSync(f);
          send("150 Skickar");
          const d = await dataConn();
          createReadStream(f).pipe(d).on("finish", () => send("226 Klart"));
          return;
        }
        case "STOR": {
          send("150 Tar emot");
          const d = await dataConn();
          const w = createWriteStream(real(arg));
          d.pipe(w);
          w.on("finish", () => send("226 Klart"));
          return;
        }
        case "MKD":
          mkdirSync(real(arg));
          return send(`257 "${posix.resolve(cwd, arg)}" skapad`);
        case "RMD":
          rmdirSync(real(arg));
          return send("250 OK");
        case "DELE":
          unlinkSync(real(arg));
          return send("250 OK");
        case "RNFR":
          statSync(real(arg));
          renameFrom = real(arg);
          return send("350 Vidare");
        case "RNTO":
          renameSync(renameFrom, real(arg));
          return send("250 OK");
        default:
          return send("502 Stöds inte");
      }
    }
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  return { port: server.address().port, log, close: () => server.close() };
}
