fn main() {
    #[cfg(target_os = "macos")]
    {
        use std::path::PathBuf;
        use std::process::Command;

        let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
        let swift_src = manifest_dir
            .parent()
            .and_then(|p| p.parent())
            .map(|root| root.join("mac").join("audiotap").join("main.swift"));

        let Some(swift_src) = swift_src else {
            return;
        };
        println!("cargo:rerun-if-changed={}", swift_src.display());

        if !swift_src.is_file() {
            return;
        }

        let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
        let out_bin = out_dir.join("meet-audiotap");

        let needs_build = match (std::fs::metadata(&swift_src), std::fs::metadata(&out_bin)) {
            (Ok(s), Ok(b)) => s.modified().ok() > b.modified().ok(),
            _ => true,
        };

        if needs_build {
            let status = Command::new("swiftc")
                .args(["-O", "-swift-version", "5", "-o"])
                .arg(&out_bin)
                .arg(&swift_src)
                .status();
            match status {
                Ok(st) if st.success() => {}
                Ok(st) => {
                    println!(
                        "cargo:warning=swiftc завершился с кодом {st}; meet-audiotap не собран"
                    );
                    return;
                }
                Err(e) => {
                    println!("cargo:warning=swiftc недоступен ({e}); meet-audiotap не собран");
                    return;
                }
            }
        }

        println!("cargo:rustc-env=MEET_AUDIOTAP_BUILT_PATH={}", out_bin.display());
    }
}
