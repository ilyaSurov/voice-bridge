fn main() {
    if std::env::var("CARGO_FEATURE_STT_VOSK").is_ok() {
        let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into());
        let vosk_dir = std::path::Path::new(&manifest).join("..").join("vosk");

        let lib_path = std::env::var("VOSK_LIB_PATH").ok().or_else(|| {
            #[cfg(windows)]
            let dll = vosk_dir.join("libvosk.dll");
            #[cfg(not(windows))]
            let dll = vosk_dir.join("libvosk.so");
            if dll.exists() {
                vosk_dir.to_str().map(String::from)
            } else {
                None
            }
        });
        if let Some(path) = &lib_path {
            println!("cargo:rustc-link-search=native={}", path);
        }

        // Копируем все DLL из vosk в каталог с exe (Windows ищет DLL рядом с exe)
        #[cfg(windows)]
        {
            use std::{fs, path::Path};

            let profile = std::env::var("PROFILE").unwrap_or_else(|_| "debug".into());

            // exe может быть в src-tauri/target/debug или в voice-bridge/target/debug — копируем в оба
            let target_dirs = [
                Path::new(&manifest).join("target").join(&profile),      // src-tauri/target/debug
                Path::new(&manifest).join("..").join("target").join(&profile), // voice-bridge/target/debug
            ];

            if let Ok(entries) = fs::read_dir(&vosk_dir) {
                let dlls: Vec<_> = entries
                    .flatten()
                    .filter_map(|e| {
                        let p = e.path();
                        if p.extension().and_then(|e| e.to_str()).map_or(false, |e| e.eq_ignore_ascii_case("dll")) {
                            p.file_name().map(|n| (p.clone(), n.to_owned()))
                        } else {
                            None
                        }
                    })
                    .collect();

                for target_dir in &target_dirs {
                    let _ = fs::create_dir_all(target_dir);
                    for (src, name) in &dlls {
                        let dst = target_dir.join(name);
                        if let Err(e) = fs::copy(src, &dst) {
                            eprintln!("cargo:warning=Не удалось скопировать {:?} в {:?}: {}", name, target_dir, e);
                        }
                    }
                }
            }
        }
    }
    tauri_build::build()
}
