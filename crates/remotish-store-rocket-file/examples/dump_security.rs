//! Diagnostik: skriver ut säkerhetsdelarna (grupper, medlemmar, tilldelningar) i en filmiljö.
//! Användning: dump_security <fil> <lösenord>
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let store = remotish_store_rocket_file::RocketFileStore::open(std::path::Path::new(&a[1]), &a[2]).unwrap();
    for (k, v) in store.payload() {
        if k.contains("Secur") || k.contains("Group") || k.contains("Role") {
            println!("{k}: {}", serde_json::to_string_pretty(v).unwrap());
        }
    }
    for b in store.payload()["BaseItems"].as_array().unwrap() {
        if !b["SecurityAssignments"].is_null() || !b["RoleIds"].is_null() {
            println!("BaseItem {} Security={} Roles={}", b["Text"], b["SecurityAssignments"], b["RoleIds"]);
        }
    }
}
