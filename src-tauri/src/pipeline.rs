//! STT (Vosk), перевод, TTS.

const SAMPLE_RATE: f32 = 16000.0;

#[cfg(feature = "stt-vosk")]
use std::cell::RefCell;
#[cfg(feature = "stt-vosk")]
thread_local! {
    static MODEL_RU: RefCell<Option<vosk::Model>> = RefCell::new(None);
    static MODEL_EN: RefCell<Option<vosk::Model>> = RefCell::new(None);
}

/// Распознавание речи из буфера 16 kHz mono i16.
/// С Vosk (feature stt-vosk) — реальное распознавание; без — заглушка по таймеру не возвращает текст.
pub fn run_stt(samples: &[i16], _source_lang: &str) -> String {
    #[cfg(feature = "stt-vosk")]
    {
        run_stt_vosk(samples, _source_lang)
    }
    #[cfg(not(feature = "stt-vosk"))]
    {
        let _ = (samples, _source_lang);
        // Без Vosk: можно подключить модель и вызывать run_stt_vosk из resources.
        // Пока возвращаем пустую строку — в UI можно добавить "демо" фразу по кнопке.
        String::new()
    }
}

#[cfg(feature = "stt-vosk")]
fn find_model_dir(base: &std::path::Path, lang: &str) -> Option<std::path::PathBuf> {
    let needle = if lang == "ru" { "ru" } else { "en" };
    let entries = std::fs::read_dir(base).ok()?;
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() && p.file_name().and_then(|n| n.to_str()).map_or(false, |n| n.to_lowercase().contains(needle)) {
            return Some(p);
        }
    }
    None
}

#[cfg(feature = "stt-vosk")]
fn get_model_path(source_lang: &str) -> Option<std::path::PathBuf> {
    use std::path::Path;
    let model_base = std::env::var("VOSK_MODEL_PATH")
        .ok()
        .filter(|s| Path::new(s).exists())
        .or_else(|| {
            std::env::current_dir()
                .ok()
                .map(|c| c.join("models"))
                .filter(|p| p.exists())
                .and_then(|p| p.to_str().map(String::from))
        })
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|p| p.join("models")))
                .filter(|p| p.exists())
                .and_then(|p| p.to_str().map(String::from))
        })
        .or_else(|| {
            std::env::current_exe().ok().and_then(|exe| {
                exe.parent()
                    .map(|dir| dir.join("..").join("..").join("..").join("models"))
                    .and_then(|path| path.canonicalize().ok())
                    .filter(|p| p.exists())
                    .and_then(|p| p.to_str().map(String::from))
            })
        })
        .unwrap_or_else(|| "models".to_string());
    let base = Path::new(&model_base);
    find_model_dir(base, source_lang)
        .or_else(|| Some(base.join(if source_lang == "ru" { "model-ru" } else { "model-en" })))
        .filter(|p| p.exists())
}

#[cfg(feature = "stt-vosk")]
fn run_stt_vosk(samples: &[i16], source_lang: &str) -> String {
    use vosk::{Model, Recognizer};

    vosk::set_log_level(vosk::LogLevel::Error);

    let path = match get_model_path(source_lang) {
        Some(p) => p,
        None => {
            eprintln!("[STT] Модель не найдена (язык {})", source_lang);
            return String::new();
        }
    };
    let path_str = path.to_str().unwrap_or("");
    let path_str = path_str.strip_prefix(r"\\?\").unwrap_or(path_str);

    let do_run = |model: &Model| -> String {
        let mut rec = match Recognizer::new(model, SAMPLE_RATE) {
            Some(r) => r,
            None => return String::new(),
        };
        rec.set_max_alternatives(0);
        rec.set_words(false);
        if rec.accept_waveform(samples).is_err() {
            return String::new();
        }
        let res = rec.final_result();
        let text = match res {
            vosk::CompleteResult::Single(s) => s.text.to_string(),
            vosk::CompleteResult::Multiple(_) => String::new(),
        };
        text.trim().to_string()
    };

    let result = if source_lang == "ru" {
        MODEL_RU.with(|cell| {
            let mut borrow = cell.borrow_mut();
            if borrow.is_none() {
                eprintln!("[STT] Загрузка модели ru (один раз)");
                *borrow = Model::new(path_str);
            }
            match borrow.as_ref() {
                Some(m) => do_run(m),
                None => String::new(),
            }
        })
    } else {
        MODEL_EN.with(|cell| {
            let mut borrow = cell.borrow_mut();
            if borrow.is_none() {
                eprintln!("[STT] Загрузка модели en (один раз)");
                *borrow = Model::new(path_str);
            }
            match borrow.as_ref() {
                Some(m) => do_run(m),
                None => String::new(),
            }
        })
    };
    let out = result.trim().to_string();
    if !out.is_empty() {
        eprintln!("[STT] Распознано: {}", out);
    }
    out
}

/// Пытается перевести фразу через Ollama (локальная LLM). При ошибке или недоступности возвращает None.
fn translate_via_ollama(text: &str, source: &str, _target: &str) -> Option<String> {
    let host = std::env::var("OLLAMA_HOST").unwrap_or_else(|_| "http://127.0.0.1:11434".to_string());
    let model = std::env::var("OLLAMA_MODEL").unwrap_or_else(|_| "llama2".to_string());
    let (src_name, tgt_name) = if source == "ru" {
        ("Russian", "English")
    } else {
        ("English", "Russian")
    };
    let prompt = format!(
        "Translate the following from {} to {}. Output only the translation, nothing else.\n\n{}: {}",
        src_name, tgt_name, src_name, text
    );
    let body = serde_json::json!({
        "model": model,
        "prompt": prompt,
        "stream": false
    });
    let client = match reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[Translate] Ollama: ошибка HTTP-клиента: {}", e);
            return None;
        }
    };
    let url = format!("{}/api/generate", host.trim_end_matches('/'));
    let res = match client.post(&url).json(&body).send() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[Translate] Ollama: запрос к {} не удался: {}", url, e);
            return None;
        }
    };
    if !res.status().is_success() {
        eprintln!(
            "[Translate] Ollama: ответ {} (модель '{}' есть? ollama list)",
            res.status(),
            model
        );
        return None;
    }
    let json: serde_json::Value = match res.json() {
        Ok(j) => j,
        Err(e) => {
            eprintln!("[Translate] Ollama: не удалось распарсить JSON: {}", e);
            return None;
        }
    };
    let out = json
        .get("response")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    match &out {
        None => eprintln!("[Translate] Ollama: пустой ответ или нет поля 'response'"),
        _ => {}
    }
    out
}

/// Локальный перевод фразы. Пробует Ollama (OLLAMA_HOST, OLLAMA_MODEL); при недоступности — заглушка.
pub fn translate_phrase(text: &str, source: &str, target: &str) -> String {
    if source == target {
        return text.to_string();
    }
    translate_via_ollama(text, source, target).unwrap_or_else(|| {
        eprintln!("[Translate] Ollama недоступен, заглушка");
        format!("[Перевод {}→{}] {}", source, target, text)
    })
}

/// Синтез речи через системный TTS (Windows SAPI/WinRT). Язык по target_lang.
pub fn run_tts(text: &str, target_lang: &str) {
    if text.is_empty() {
        return;
    }
    eprintln!("[TTS] Запрос: {} (язык {})", text, target_lang);
    let mut tts = match tts::Tts::default() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[TTS] Ошибка инициализации: {:?}", e);
            return;
        }
    };
    let voices = match tts.voices() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[TTS] Ошибка получения голосов: {:?}", e);
            return;
        }
    };
    let lang_prefix = if target_lang == "ru" { "ru" } else { "en" };
    if let Some(voice) = voices
        .into_iter()
        .find(|v| v.language().to_string().starts_with(lang_prefix))
    {
        let _ = tts.set_voice(&voice);
    }
    if let Err(e) = tts.speak(text, false) {
        eprintln!("[TTS] Ошибка speak: {:?}", e);
        return;
    }
    // Даём время на воспроизведение (иначе Tts дропается и звук обрывается)
    let ms = (text.len() as u64).saturating_mul(80).max(500).min(15_000);
    std::thread::sleep(std::time::Duration::from_millis(ms));
}
