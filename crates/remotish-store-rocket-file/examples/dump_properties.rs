//! Diagnostik: skriver ut egenskapsblocken (GUID och avkodad data) för objekt med ett visst namn
//! i en Rocket-filmiljö. Användning: dump_properties <fil> <lösenord> <objektnamn>
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let store = remotish_store_rocket_file::RocketFileStore::open(std::path::Path::new(&a[1]), &a[2]).unwrap();
    let snap = store.load();
    for b in store.payload()["BaseItems"].as_array().unwrap().iter().filter(|b| b["Text"] == a[3].as_str()) {
        let mut b = b.clone();
        if let Some(list) = b["PropertiesData"].as_array_mut() {
            for p in list {
                let d = remotish_store_rocket_sql::rocket_blocks::decode_data(p["XmlData"].as_str().unwrap_or_default()).into_owned();
                p["XmlData"] = serde_json::Value::String(d);
            }
        }
        println!("RÅ {}", serde_json::to_string_pretty(&b).unwrap());
    }
    for item in snap.items.iter().filter(|i| i.text == a[3]) {
        println!("OBJEKT {} ({:?})", item.id, item.node_type);
        for p in snap.properties_of(item.id) {
            let d = remotish_store_rocket_sql::rocket_blocks::decode_data(&p.data);
            println!("  BLOCK {} användare {}: {}", p.role_property_id, p.user_id, &d[..d.len().min(600)]);
        }
    }
}

#[allow(dead_code)]
fn raw() {}
