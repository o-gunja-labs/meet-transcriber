fn main() {
    println!("cargo:rerun-if-env-changed=MEET_RELEASE_VERSION");
    tauri_build::build()
}
