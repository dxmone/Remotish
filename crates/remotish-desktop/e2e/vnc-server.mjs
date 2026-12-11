// En minimal VNC-server (RFB 3.8) för testerna, bara 127.0.0.1: ingen säkerhet, en liten grå
// bild (raw) och en logg över tangenthändelser (keysym och nedtryckt/släppt).
import net from "node:net";

export async function vncServer({ width = 64, height = 48 } = {}) {
  const keys = [];
  const server = net.createServer((c) => {
    c.on("error", () => {});
    let buf = Buffer.alloc(0);
    let stage = "version";
    const frame = () => {
      const head = Buffer.alloc(4 + 12);
      head.writeUInt8(0, 0); // FramebufferUpdate
      head.writeUInt16BE(1, 2);
      head.writeUInt16BE(0, 4);
      head.writeUInt16BE(0, 6);
      head.writeUInt16BE(width, 8);
      head.writeUInt16BE(height, 10);
      head.writeInt32BE(0, 12); // raw
      c.write(Buffer.concat([head, Buffer.alloc(width * height * 4, 0x80)]));
    };
    c.write("RFB 003.008\n");
    c.on("data", (chunk) => {
      buf = Buffer.concat([buf, chunk]);
      for (;;) {
        if (stage === "version") {
          if (buf.length < 12) return;
          buf = buf.subarray(12);
          c.write(Buffer.from([1, 1])); // en säkerhetstyp: ingen
          stage = "security";
        } else if (stage === "security") {
          if (buf.length < 1) return;
          buf = buf.subarray(1);
          c.write(Buffer.from([0, 0, 0, 0]));
          stage = "init";
        } else if (stage === "init") {
          if (buf.length < 1) return;
          buf = buf.subarray(1);
          const name = Buffer.from("test");
          const init = Buffer.alloc(24);
          init.writeUInt16BE(width, 0);
          init.writeUInt16BE(height, 2);
          Buffer.from([32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0]).copy(init, 4);
          init.writeUInt32BE(name.length, 20);
          c.write(Buffer.concat([init, name]));
          stage = "normal";
        } else {
          if (buf.length < 1) return;
          const need = { 0: 20, 3: 10, 4: 8, 5: 6 }[buf[0]];
          let len = need;
          if (buf[0] === 2) {
            if (buf.length < 4) return;
            len = 4 + 4 * buf.readUInt16BE(2);
          } else if (buf[0] === 6) {
            if (buf.length < 8) return;
            len = 8 + buf.readUInt32BE(4);
          } else if (need === undefined) {
            buf = Buffer.alloc(0); // okänt meddelande: resten kastas
            return;
          }
          if (buf.length < len) return;
          const msg = buf.subarray(0, len);
          buf = buf.subarray(len);
          if (msg[0] === 3 && msg[1] === 0) frame(); // bara fullständiga uppdateringar besvaras
          if (msg[0] === 4) keys.push({ down: msg[1] === 1, keysym: msg.readUInt32BE(4) });
        }
      }
    });
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  return { port: server.address().port, keys, close: () => server.close() };
}
