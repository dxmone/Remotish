//! Tolkar alla .ini-filer i en SecureCRT-sessionskatalog och skriver ut en sammanfattning
//! utan hemliga värden. Användning: cargo run -p remotish-import --example scan_securecrt [katalog]
use remotish_import::securecrt::{parse_ini, to_connection};

fn main() {
    let dir = std::env::args().nth(1).map(std::path::PathBuf::from).unwrap_or_else(|| {
        std::path::Path::new(&std::env::var_os("APPDATA").expect("APPDATA")).join("VanDyke/Config/Sessions")
    });
    for entry in std::fs::read_dir(&dir).expect("läsa katalog") {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "ini") {
            let text = std::fs::read_to_string(&path).unwrap();
            match parse_ini(&text, &path.display().to_string()) {
                Ok(ini) => {
                    let name = path.file_stem().unwrap().to_string_lossy().into_owned();
                    let c = to_connection(vec![], name.clone(), &ini);
                    println!("{name}: {} nycklar, protokoll {:?}, port {:?}", ini.len(), c.summary.protocol, c.summary.port);
                }
                Err(e) => println!("FEL: {e}"),
            }
        }
    }
}
