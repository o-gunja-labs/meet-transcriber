//! CLI-утилита `meet` (полная версия на Этапе 5; уже умеет индексировать и искать архив 0.6.x).

use anyhow::Result;
use meet_core::{AppPaths, LibraryQuery, Settings};
use meet_store::Store;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let paths = AppPaths::discover();
    let settings = Settings::load(&paths);
    let store = Store::open(&paths, &settings)?;

    match args.get(1).map(String::as_str) {
        Some("index") | None => {
            let stats = store.sync()?;
            println!("{}", serde_json::to_string_pretty(&stats)?);
        }
        Some("search") => {
            let q = args.get(2).cloned().unwrap_or_default();
            store.sync()?;
            let hits = store.list_recordings(&LibraryQuery {
                q: Some(q),
                limit: Some(20),
                ..Default::default()
            })?;
            println!("{}", serde_json::to_string_pretty(&hits)?);
        }
        Some("voices") => {
            let voices = store.list_voices()?;
            println!("{}", serde_json::to_string_pretty(&voices)?);
        }
        Some(cmd) => {
            eprintln!("Неизвестная команда: {cmd}. Доступны: index, search <запрос>, voices");
            std::process::exit(2);
        }
    }
    Ok(())
}
