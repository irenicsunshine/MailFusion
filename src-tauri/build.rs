fn main() {
    // Load .env and emit each key as a compile-time env var
    let env_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".env");
    if let Ok(contents) = std::fs::read_to_string(&env_path) {
        for line in contents.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                println!("cargo:rustc-env={}={}", key.trim(), value.trim());
            }
        }
    }
    // Tell Cargo to re-run this build script if .env changes
    println!("cargo:rerun-if-changed=.env");

    tauri_build::build()
}
