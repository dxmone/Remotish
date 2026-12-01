//! SecureCRT:s XML-format för inställningar (Tools → Export Settings / Import Settings from XML
//! File, `SecureCRT /EXPORT`): rotelementet `<VanDyke version="3.0">` med nycklar (`<key name>`) för
//! mappar och sessioner under `Sessions`, och värden som `<string name>`, `<dword name>` (decimalt),
//! `<array name>` med `<string>`-rader och `<binary name>` (hex-byte med mellanslag) – samma namn som
//! i sessionens `.ini`-fil (`S:`, `D:`, `Z:`, `B:`).
//!
//! Formatet är jämfört med en riktig, publik export från SecureCRT 9.6.3
//! (<https://github.com/Ko-nT/SecureCRT-Highlight-Config-Cisco/blob/main/SecureCRT.xml>): UTF-8 utan
//! BOM, LF, tabbindrag, `<string name="Product Version">` och syskonnycklarna `Global`, `Keywords`,
//! `SSH2` … bredvid `Sessions`, `Is Session` först i varje session, tomma värden som `<string
//! name=".."/>`/`<array name=".."/>` och `Description` som `<array>`. Fixturen
//! `tests/fixtures/securecrt-9.6-export.xml` bygger på den exporten.
//!
//! "Use"-flaggorna styr värdet bredvid: `Use Answerback`/`Answerback`, `Idle Check`/`Idle Timeout`,
//! `Use Script File`/`Script Filename V2` och `Start Log Upon Connect`/`Log Filename V2` – ett värde
//! med flaggan 0 används inte. Portforwards skrivs som `Port Forward Table V2`/`Reverse Forward Table
//! V2` i formatet som VanDykes eget skript beskriver (`Name|ListenHost,ListenPort|TargetHostDiff?|
//! TargetHost|TargetPort||`, dynamisk `|0|socks,|`, <https://www.vandyke.com/support/scripting/scripting-examples/scripts/ImportKittyDatabaseIntoSecureCRTSessions.vbs.txt>).
//! V3-tabellerna (som 9.6 skriver) och `Login Script V4` (inloggningsparen) har inget publikt
//! radformat: V3-rader läses om de följer V2-formatet, annars hoppas de över och nämns;
//! inloggningsparen och lösenord exporteras inte. I riktiga SecureCRT 8.0-sessioner
//! (github.com/longcp/tools-secureCRT8_0_config) är paren `S:"Login Script V3"=02:<hex>`, alltså
//! krypterade som lösenord; publika `.ini` med innehåll i `Login Script V4` eller
//! `Port Forward Table V3` har inte hittats.
//!
//! Alternativen översätts med `script_ext::get_option`/`set_option` (samma namn som
//! `SessionConfiguration.GetOption`).

use crate::script_ext::{get_option, set_option};
use remotish_core::ConnectionSettings;
use remotish_core::settings::PortForward;
use remotish_pyscript::ExtValue;

/// Alternativen som exporteras (utöver porten, som heter `[SSH2] Port` för SSH och annars `Port`).
pub const EXPORTED: &[&str] = &[
    "Protocol Name",
    "Hostname",
    "Username",
    "Emulation",
    "Rows",
    "Cols",
    "Scrollback",
    "Color Scheme",
    "Output Transformer Name",
    "Local Echo",
    "Auto Reconnect",
    "Close On Disconnect",
    "Clear On Disconnect",
    "Use Answerback",
    "Answerback",
    "Idle Check",
    "Idle String",
    "Idle Timeout",
    "Log Filename V2",
    "Start Log Upon Connect",
    "Append Log",
    "Raw Log",
    "New Log File At Midnight",
    "Log Only Custom",
    "Custom Log Message Connect",
    "Custom Log Message Disconnect",
    "Custom Log Message Each Line",
    "Forward X11",
    "Enable Agent Forwarding",
    "Cipher List",
    "MAC List",
    "Key Exchange Algorithms",
    "Host Key Algorithms",
    "Identity Filename V2",
    "Com Port",
    "Baud Rate",
    "Shell Path",
    "Send Initial Carriage Return",
    "Use Script File",
    "Script Filename V2",
    "Script Arguments",
];

/// En session i exporten: mappväg (under Sessions), namn, inställningar och beskrivning.
#[derive(Debug, Clone, PartialEq)]
pub struct XmlSession {
    pub folder: Vec<String>,
    pub name: String,
    pub settings: ConnectionSettings,
    pub description: Option<String>,
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            // Styrtecken är inte tillåtna i XML 1.0 (utom tab/radslut).
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => o.push_str(&format!("&#x{:X};", c as u32)),
            c => o.push(c),
        }
    }
    o
}

/// En rad i `Port Forward Table V2`/`Reverse Forward Table V2`: `Name|ListenPort|TargetHostDiff?|
/// TargetHost|TargetPort||` (VanDykes format, se modulkommentaren).
fn forward_line(name: &str, bind_port: u16, host: &str, port: u16) -> String {
    let local_target = host.is_empty() || host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1";
    if local_target {
        format!("{name}|{bind_port}|0||{port}||")
    } else {
        format!("{name}|{bind_port}|1|{host}|{port}||")
    }
}

/// Portforwardtabellerna för exporten: (lokala och dynamiska, fjärr).
fn forward_tables(s: &ConnectionSettings) -> (Vec<String>, Vec<String>) {
    let (mut local, mut remote) = (Vec::new(), Vec::new());
    for f in &s.port_forwards {
        match f {
            PortForward::Local { bind_port, host, port } => local.push(forward_line(&format!("Local {}", local.len() + 1), *bind_port, host, *port)),
            PortForward::Dynamic { bind_port } => local.push(format!("Dynamic {}|{bind_port}|0|socks,|{bind_port}||", local.len() + 1)),
            PortForward::Remote { bind_port, host, port } => remote.push(forward_line(&format!("Remote {}", remote.len() + 1), *bind_port, host, *port)),
        }
    }
    (local, remote)
}

/// Läser en rad i en portforwardtabell (V2-formatet). `remote` för `Reverse Forward Table`.
fn parse_forward(line: &str, remote: bool) -> Option<PortForward> {
    let f: Vec<&str> = line.split('|').collect();
    if f.len() < 5 {
        return None;
    }
    // "ListenHost,ListenPort" eller bara "ListenPort".
    let bind_port: u16 = f[1].rsplit(',').next()?.trim().parse().ok()?;
    let target = f[3].trim();
    if !remote && target.to_ascii_lowercase().starts_with("socks") {
        return Some(PortForward::Dynamic { bind_port });
    }
    let port: u16 = f[4].trim().parse().ok()?;
    // TargetHostDiff = 0: målet är SSH-servern (lokal forward) eller den här datorn (fjärrforward).
    let host = if f[2].trim() == "1" && !target.is_empty() { target.to_string() } else { "localhost".to_string() };
    Some(if remote { PortForward::Remote { bind_port, host, port } } else { PortForward::Local { bind_port, host, port } })
}

/// Värdena för en session som (typ, namn, text): `string`, `dword` eller `array` (rader i texten).
/// `Is Session` först, som i SecureCRT:s egen export.
pub fn session_values(s: &ConnectionSettings, description: Option<&str>) -> Vec<(&'static str, String, Vec<String>)> {
    let mut out = vec![("dword", "Is Session".to_string(), vec!["1".to_string()])];
    let ssh = matches!(s.protocol, remotish_core::Protocol::Ssh | remotish_core::Protocol::OpenSsh | remotish_core::Protocol::Sftp | remotish_core::Protocol::Ssh1);
    let port_name = if ssh { "[SSH2] Port" } else { "Port" };
    for name in EXPORTED.iter().copied().chain([port_name]) {
        match get_option(s, name) {
            Ok(ExtValue::Int(i)) => out.push(("dword", name.to_string(), vec![i.max(0).to_string()])),
            Ok(ExtValue::Bool(b)) => out.push(("dword", name.to_string(), vec![u8::from(b).to_string()])),
            Ok(ExtValue::Str(v)) => out.push(("string", name.to_string(), vec![v])),
            Ok(ExtValue::List(l)) => out.push(("array", name.to_string(), l)),
            Ok(ExtValue::None) | Err(_) => {}
        }
    }
    if ssh {
        let (local, remote) = forward_tables(s);
        out.push(("array", "Port Forward Table V2".into(), local));
        out.push(("array", "Reverse Forward Table V2".into(), remote));
    }
    let lines: Vec<String> = description.map(|d| d.lines().map(str::to_string).collect()).unwrap_or_default();
    out.push(("array", "Description".into(), lines));
    out
}

/// Skriver sessionerna som SecureCRT-XML.
pub fn export(sessions: &[XmlSession]) -> String {
    // Bygg ett träd: mapp → (undermappar, sessioner), i ordning.
    #[derive(Default)]
    struct Node<'a> {
        folders: Vec<(String, Node<'a>)>,
        sessions: Vec<&'a XmlSession>,
    }
    let mut root = Node::default();
    for s in sessions {
        let mut n = &mut root;
        for f in &s.folder {
            let i = match n.folders.iter().position(|(name, _)| name == f) {
                Some(i) => i,
                None => {
                    n.folders.push((f.clone(), Node::default()));
                    n.folders.len() - 1
                }
            };
            n = &mut n.folders[i].1;
        }
        n.sessions.push(s);
    }
    fn write(out: &mut String, n: &Node, depth: usize) {
        let ind = "\t".repeat(depth);
        for (name, child) in &n.folders {
            out.push_str(&format!("{ind}<key name=\"{}\">\n", esc(name)));
            write(out, child, depth + 1);
            out.push_str(&format!("{ind}</key>\n"));
        }
        for s in &n.sessions {
            out.push_str(&format!("{ind}<key name=\"{}\">\n", esc(&s.name)));
            for (kind, name, v) in session_values(&s.settings, s.description.as_deref()) {
                let ind2 = format!("{ind}\t");
                match kind {
                    "array" if v.is_empty() => out.push_str(&format!("{ind2}<array name=\"{}\"/>\n", esc(&name))),
                    "array" => {
                        out.push_str(&format!("{ind2}<array name=\"{}\">\n", esc(&name)));
                        for line in &v {
                            out.push_str(&format!("{ind2}\t<string>{}</string>\n", esc(line)));
                        }
                        out.push_str(&format!("{ind2}</array>\n"));
                    }
                    // Tomma värden skrivs som `<string name=".."/>`, som SecureCRT gör.
                    _ if v[0].is_empty() => out.push_str(&format!("{ind2}<{kind} name=\"{}\"/>\n", esc(&name))),
                    _ => out.push_str(&format!("{ind2}<{kind} name=\"{}\">{}</{kind}>\n", esc(&name), esc(&v[0]))),
                }
            }
            out.push_str(&format!("{ind}</key>\n"));
        }
    }
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<VanDyke version=\"3.0\">\n\t<key name=\"Sessions\">\n");
    write(&mut out, &root, 2);
    out.push_str("\t</key>\n</VanDyke>\n");
    out
}

/// Resultatet av en import: sessionerna och alternativ som inte kunde tolkas (namn).
#[derive(Debug, Default)]
pub struct Imported {
    pub sessions: Vec<XmlSession>,
    pub skipped: Vec<String>,
}

/// Läser sessionerna ur SecureCRT-XML. Varje session utgår från `template` (Default-sessionen).
/// Mallarna `Default`/`Default_*` i roten och `__FolderData__` hoppas över, som vid `.ini`-import.
pub fn import(text: &str, template: &ConnectionSettings) -> Result<Imported, String> {
    let doc = roxmltree::Document::parse(text.trim_start_matches('\u{feff}')).map_err(|e| format!("Ogiltig XML: {e}"))?;
    let root = doc.root_element();
    if !root.has_tag_name("VanDyke") {
        return Err("Filen är ingen SecureCRT-export (rotelementet VanDyke saknas)".into());
    }
    let sessions = root
        .children()
        .find(|n| n.has_tag_name("key") && n.attribute("name").is_some_and(|a| a.eq_ignore_ascii_case("Sessions")))
        .ok_or("Exporten innehåller inga sessioner (nyckeln Sessions saknas)")?;
    let mut out = Imported::default();
    walk(sessions, &mut Vec::new(), template, &mut out);
    Ok(out)
}

fn is_value(n: &roxmltree::Node) -> bool {
    n.is_element() && matches!(n.tag_name().name(), "string" | "dword" | "array" | "binary")
}

fn walk(node: roxmltree::Node, folder: &mut Vec<String>, template: &ConnectionSettings, out: &mut Imported) {
    for child in node.children().filter(|c| c.has_tag_name("key")) {
        let name = child.attribute("name").unwrap_or_default().to_string();
        if name == "__FolderData__" || (folder.is_empty() && (name == "Default" || name.starts_with("Default_"))) {
            continue;
        }
        if !child.children().any(|c| is_value(&c)) {
            folder.push(name);
            walk(child, folder, template, out);
            folder.pop();
            continue;
        }
        let mut s = template.clone();
        let mut description = None;
        let mut is_session = true;
        // "Use"-flaggorna (namn i gemener, på/av) och portforwards ur tabellerna.
        let mut flags: Vec<(String, bool)> = Vec::new();
        let mut forwards: Option<Vec<PortForward>> = None;
        for v in child.children().filter(is_value) {
            let key = v.attribute("name").unwrap_or_default();
            let lines: Vec<String> = v.children().filter(|c| c.has_tag_name("string")).map(|c| c.text().unwrap_or_default().to_string()).collect();
            let text = match v.tag_name().name() {
                "array" => lines.join("\n"),
                "binary" => continue,
                _ => v.text().unwrap_or_default().to_string(),
            };
            let lower = key.trim().to_ascii_lowercase();
            if lower == "description" {
                description = Some(text).filter(|t| !t.is_empty());
                continue;
            }
            if lower == "is session" {
                is_session = text.trim() != "0";
                continue;
            }
            if matches!(lower.as_str(), "use answerback" | "idle check" | "use script file" | "start log upon connect") {
                flags.push((lower, text.trim() != "0"));
                continue;
            }
            let table = if lower.starts_with("port forward table v") {
                Some(false)
            } else if lower.starts_with("reverse forward table v") {
                Some(true)
            } else {
                None
            };
            if let Some(remote) = table {
                for line in lines.iter().filter(|l| !l.trim().is_empty()) {
                    match parse_forward(line, remote) {
                        Some(f) => forwards.get_or_insert_with(Vec::new).push(f),
                        None => out.skipped.push(key.to_string()),
                    }
                }
                continue;
            }
            // `Protocol Name` före porten spelar ingen roll: båda portnamnen sätter samma fält.
            if set_option(&mut s, key, &text).is_err() && !text.is_empty() {
                out.skipped.push(key.to_string());
            }
        }
        // Värden vars "Use"-flagga är 0 används inte (SecureCRT sparar dem ändå).
        for (flag, on) in flags {
            if on {
                continue;
            }
            match flag.as_str() {
                "use answerback" => s.terminal.answerback = None,
                "idle check" => s.terminal.anti_idle_interval = 0,
                "use script file" => s.logon.script = None,
                _ => s.terminal.log_file = None,
            }
        }
        if let Some(f) = forwards {
            s.port_forwards = f;
        }
        if is_session {
            out.sessions.push(XmlSession { folder: folder.clone(), name, settings: s, description });
        } else {
            folder.push(name);
            walk(child, folder, template, out);
            folder.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_core::Protocol;

    #[test]
    fn round_trip_with_folders_and_escaping() {
        let mut a = ConnectionSettings { protocol: Protocol::Ssh, host: "router<1>".into(), port: Some(2222), username: Some("admin".into()), ..Default::default() };
        a.terminal.close_on_disconnect = true;
        a.terminal.color_scheme = Some("Solarized Dark".into());
        a.logon.initial_cr = true;
        a.logon.script = Some(r"C:\Skript\in.py".into());
        let b = ConnectionSettings { protocol: Protocol::Telnet, host: "sw & co".into(), port: Some(23), ..Default::default() };
        let list = vec![
            XmlSession { folder: vec!["Nät".into(), "Kärna".into()], name: "r1".into(), settings: a.clone(), description: Some("Rad 1\nRad 2".into()) },
            XmlSession { folder: vec![], name: "sw".into(), settings: b.clone(), description: None },
        ];
        let xml = export(&list);
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<VanDyke version=\"3.0\">"));
        assert!(xml.contains("<dword name=\"[SSH2] Port\">2222</dword>"), "{xml}");
        assert!(xml.contains("<string name=\"Hostname\">router&lt;1&gt;</string>"));
        assert!(xml.contains("<dword name=\"Close On Disconnect\">1</dword>"));
        assert!(xml.contains("<dword name=\"Port\">23</dword>"));
        assert!(!xml.to_lowercase().contains("password"));
        let back = import(&xml, &ConnectionSettings::default()).unwrap();
        assert!(back.skipped.is_empty(), "{:?}", back.skipped);
        assert_eq!(back.sessions.len(), 2);
        let r1 = back.sessions.iter().find(|s| s.name == "r1").unwrap();
        assert_eq!(r1.folder, vec!["Nät".to_string(), "Kärna".to_string()]);
        assert_eq!(r1.description.as_deref(), Some("Rad 1\nRad 2"));
        assert_eq!((r1.settings.host.as_str(), r1.settings.port, r1.settings.protocol), ("router<1>", Some(2222), Protocol::Ssh));
        assert!(r1.settings.terminal.close_on_disconnect && r1.settings.logon.initial_cr);
        assert_eq!(r1.settings.logon.script.as_deref(), Some(r"C:\Skript\in.py"));
        assert_eq!(r1.settings.terminal.color_scheme.as_deref(), Some("Solarized Dark"));
        let sw = back.sessions.iter().find(|s| s.name == "sw").unwrap();
        assert_eq!((sw.settings.host.as_str(), sw.settings.protocol, sw.folder.len()), ("sw & co", Protocol::Telnet, 0));
    }

    #[test]
    fn securecrt_style_file_with_templates_and_unknown_values() {
        let xml = "\u{feff}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<VanDyke version=\"3.0\"><key name=\"Sessions\">\
            <key name=\"Default\"><string name=\"Hostname\">mall</string></key>\
            <key name=\"Labb\"><key name=\"__FolderData__\"><string name=\"Folder List\"></string></key>\
            <key name=\"srv1\"><string name=\"Protocol Name\">SSH2</string><string name=\"Hostname\">10.0.0.1</string>\
            <dword name=\"[SSH2] Port\">22</dword><binary name=\"Normal Font v2\">0011</binary><dword name=\"Okänd sak\">5</dword>\
            <array name=\"Description\"><string>Labbserver</string></array></key></key></key></VanDyke>";
        let mut template = ConnectionSettings::default();
        template.terminal.scrollback = 777;
        let r = import(xml, &template).unwrap();
        assert_eq!(r.sessions.len(), 1, "Default och __FolderData__ hoppas över");
        let s = &r.sessions[0];
        assert_eq!((s.folder.clone(), s.name.as_str(), s.settings.host.as_str(), s.settings.terminal.scrollback), (vec!["Labb".to_string()], "srv1", "10.0.0.1", 777));
        assert_eq!(r.skipped, vec!["Okänd sak".to_string()]);
        assert!(import("<root/>", &template).unwrap_err().contains("VanDyke"));
    }

    /// Fixturen bygger på en riktig SecureCRT 9.6.3-export (källor i filens kommentar).
    const FIXTURE: &str = include_str!("../tests/fixtures/securecrt-9.6-export.xml");

    /// Värdena (typ, text) i en sessionsnyckel, med arrayer som rader skilda av `\n`.
    fn values_of(xml: &str, path: &[&str]) -> Vec<(String, String, String)> {
        let doc = roxmltree::Document::parse(xml).unwrap();
        let mut node = doc.root_element().children().find(|n| n.attribute("name") == Some("Sessions")).unwrap();
        for p in path {
            node = node.children().find(|n| n.has_tag_name("key") && n.attribute("name") == Some(p)).unwrap_or_else(|| panic!("{p} saknas"));
        }
        node.children()
            .filter(|n| n.is_element() && !n.has_tag_name("key"))
            .map(|n| {
                let text = if n.has_tag_name("array") { n.children().filter(|c| c.is_element()).map(|c| c.text().unwrap_or_default()).collect::<Vec<_>>().join("\n") } else { n.text().unwrap_or_default().to_string() };
                (n.tag_name().name().to_string(), n.attribute("name").unwrap().to_string(), text)
            })
            .collect()
    }

    #[test]
    fn real_securecrt_export_fixture() {
        let r = import(FIXTURE, &ConnectionSettings::default()).unwrap();
        let names: Vec<_> = r.sessions.iter().map(|s| (s.folder.join("/"), s.name.as_str())).collect();
        assert_eq!(names, vec![("Labb/Kärna & kant".to_string(), "router1"), ("Labb".into(), "switch <2>"), ("Labb".into(), "tunnel")], "Default och Default_LocalShell hoppas över");

        let r1 = &r.sessions[0].settings;
        assert_eq!((r1.protocol, r1.host.as_str(), r1.port, r1.username.as_deref()), (Protocol::Ssh, "192.0.2.1", Some(2222), Some("testuser")));
        assert_eq!((r1.ssh.ciphers.clone(), r1.ssh.agent_forwarding, r1.identity_file.as_deref()), (vec!["aes256-gcm@openssh.com".to_string(), "aes256-ctr".into()], true, Some(r"${VDS_CONFIG_PATH}\Keys\test_ed25519")));
        let t = &r1.terminal;
        assert_eq!((t.emulation.as_str(), t.rows, t.cols, t.scrollback, t.color_scheme.as_deref()), ("vt100", 40, 132, 20000, Some("Solarized Dark")));
        assert_eq!((t.answerback.as_deref(), t.anti_idle.as_deref(), t.anti_idle_interval, t.close_on_disconnect, t.auto_reconnect), (Some(r"remotish\r"), Some(r"\r"), 60, true, true));
        assert_eq!(t.log_file.as_deref(), Some(r"C:\Loggar\%S_%Y%M%D.log"));
        assert_eq!((r1.logon.initial_cr, r1.logon.script.as_deref(), r1.logon.script_args.as_deref()), (true, Some(r"C:\Skript\logon.py"), Some("--snabb")));
        assert_eq!(r.sessions[0].description.as_deref(), Some("Kärnrouter\nRack 4 \"A\""));

        // "Use"-flaggor = 0: värdet bredvid används inte.
        let sw = &r.sessions[1].settings;
        assert_eq!((sw.protocol, sw.port, sw.terminal.emulation.as_str()), (Protocol::Telnet, Some(2323), "vt220"));
        assert_eq!((sw.terminal.answerback.clone(), sw.logon.script.clone(), sw.terminal.anti_idle_interval, sw.terminal.log_file.clone()), (None, None, 0, None));

        // Port Forward Table V2 i VanDykes format.
        let tunnel = &r.sessions[2].settings;
        assert_eq!(
            tunnel.port_forwards,
            vec![
                PortForward::Local { bind_port: 8080, host: "web.example.net".into(), port: 80 },
                PortForward::Local { bind_port: 5432, host: "localhost".into(), port: 5432 },
                PortForward::Dynamic { bind_port: 1080 },
                PortForward::Remote { bind_port: 9000, host: "192.0.2.60".into(), port: 3000 },
                PortForward::Remote { bind_port: 2200, host: "localhost".into(), port: 22 },
            ]
        );

        // Okända alternativ nämns; tomma tabeller, flaggor och binära värden gör det inte.
        assert!(r.skipped.contains(&"Keyword Set".to_string()) && r.skipped.contains(&"Request pty".to_string()), "{:?}", r.skipped);
        for quiet in ["Login Script V4", "Port Forward Table V3", "Use Answerback", "Idle Check", "ANSI Color RGB", "Password V2"] {
            assert!(!r.skipped.iter().any(|s| s == quiet), "{quiet} i {:?}", r.skipped);
        }
    }

    #[test]
    fn real_export_round_trip() {
        let first = import(FIXTURE, &ConnectionSettings::default()).unwrap();
        let xml = export(&first.sessions);
        // Samma form som SecureCRT:s export: deklaration, rot, tabbar, LF, ingen BOM, tomma värden stängda.
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<VanDyke version=\"3.0\">\n\t<key name=\"Sessions\">\n\t\t<key name=\"Labb\">\n"), "{xml}");
        assert!(!xml.contains('\r') && !xml.contains("></string>") && !xml.contains("></array>"));
        assert!(!xml.to_lowercase().contains("password"));

        // Varje värde som finns i både fixturen och exporten är lika (router1 är skriven med
        // SecureCRT:s egna värden), och "Is Session" kommer först.
        let ours = values_of(&xml, &["Labb", "Kärna & kant", "router1"]);
        assert_eq!((ours[0].0.as_str(), ours[0].1.as_str(), ours[0].2.as_str()), ("dword", "Is Session", "1"));
        let real = values_of(FIXTURE, &["Labb", "Kärna & kant", "router1"]);
        let mut compared = 0;
        for (kind, name, text) in &ours {
            if let Some((rk, _, rt)) = real.iter().find(|(_, n, _)| n == name) {
                assert_eq!((kind, text), (rk, rt), "{name}");
                compared += 1;
            }
        }
        assert!(compared >= 30, "jämförde bara {compared} värden");

        // Portforwards i V2-formatet.
        let tunnel = values_of(&xml, &["Labb", "tunnel"]);
        let table = |n: &str| tunnel.iter().find(|(_, name, _)| name == n).map(|(_, _, t)| t.clone()).unwrap();
        assert_eq!(table("Port Forward Table V2"), "Local 1|8080|1|web.example.net|80||\nLocal 2|5432|0||5432||\nDynamic 3|1080|0|socks,|1080||");
        assert_eq!(table("Reverse Forward Table V2"), "Remote 1|9000|1|192.0.2.60|3000||\nRemote 2|2200|0||22||");

        // Import av exporten ger samma sessioner, och en ny export samma text.
        let second = import(&xml, &ConnectionSettings::default()).unwrap();
        assert!(second.skipped.is_empty(), "{:?}", second.skipped);
        assert_eq!(second.sessions.len(), 3);
        for (a, b) in first.sessions.iter().zip(&second.sessions) {
            assert_eq!((&a.folder, &a.name, &a.description), (&b.folder, &b.name, &b.description));
            assert_eq!((&a.settings.host, a.settings.port, &a.settings.port_forwards, &a.settings.terminal.answerback, &a.settings.logon.script), (&b.settings.host, b.settings.port, &b.settings.port_forwards, &b.settings.terminal.answerback, &b.settings.logon.script));
        }
        assert_eq!(export(&second.sessions), xml);
    }
}
