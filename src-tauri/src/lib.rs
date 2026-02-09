//! Voice Bridge — офлайн перевод голоса RU↔EN.
//! Пайплайн: микрофон (cpal) → Vosk (STT) → перевод → TTS → динамики.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tokio::time::interval;

mod pipeline;

use pipeline::{run_stt, run_tts, translate_phrase};

/// Состояние записи и буфера аудио (16 kHz, mono, i16).
/// Поток записи хранится в порождённом потоке и сбрасывается при остановке.
pub struct BridgeState {
    pub audio_buffer: Arc<Mutex<Vec<i16>>>,
    pub inbound_audio_buffer: Arc<Mutex<Vec<i16>>>,
    pub is_running: Arc<AtomicBool>,
    pub source_lang: Arc<Mutex<String>>,
    pub target_lang: Arc<Mutex<String>>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct TranslationEntry {
    pub original: String,
    pub translated: String,
    pub time: String,
    /// "outbound" = ваш голос → перевод для созвона; "inbound" = голос собеседника → перевод вам
    #[serde(default)]
    pub direction: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
struct StartRecordingArgs {
    #[serde(rename = "sourceLang")]
    source_lang: String,
    #[serde(rename = "targetLang")]
    target_lang: String,
    #[serde(rename = "callMode", default)]
    call_mode: bool,
    #[serde(rename = "micDeviceName")]
    mic_device_name: Option<String>,
    #[serde(rename = "inboundDeviceName")]
    inbound_device_name: Option<String>,
}

#[derive(Deserialize)]
struct DemoPhraseArgs {
    #[serde(rename = "targetLang")]
    target_lang: String,
}

#[tauri::command]
fn get_audio_input_devices() -> Result<Vec<AudioDeviceInfo>, String> {
    let host = cpal::default_host();
    let mut list = Vec::new();
    for (idx, device) in host.input_devices().map_err(|e| e.to_string())?.enumerate() {
        let name = device
            .name()
            .map(|n| n.to_string())
            .unwrap_or_else(|_| format!("Устройство {}", idx));
        list.push(AudioDeviceInfo {
            id: name.clone(),
            name,
        });
    }
    Ok(list)
}

#[tauri::command]
fn get_audio_output_devices() -> Result<Vec<AudioDeviceInfo>, String> {
    let host = cpal::default_host();
    let mut list = Vec::new();
    for (idx, device) in host.output_devices().map_err(|e| e.to_string())?.enumerate() {
        let name = device
            .name()
            .map(|n| n.to_string())
            .unwrap_or_else(|_| format!("Устройство {}", idx));
        list.push(AudioDeviceInfo {
            id: name.clone(),
            name,
        });
    }
    Ok(list)
}

fn find_input_device_by_name(host: &cpal::Host, name: &str) -> Option<cpal::Device> {
    for device in host.input_devices().ok()? {
        if device
            .name()
            .map(|n| n.to_string() == name)
            .unwrap_or(false)
        {
            return Some(device);
        }
    }
    None
}

#[tauri::command]
fn start_recording(
    state: tauri::State<BridgeState>,
    app: AppHandle,
    args: StartRecordingArgs,
) -> Result<String, String> {
    let source_lang = args.source_lang.clone();
    let target_lang = args.target_lang.clone();
    let call_mode = args.call_mode;
    let mic_device_name = args.mic_device_name.clone();
    let inbound_device_name = args.inbound_device_name.clone();

    if state.is_running.swap(true, Ordering::SeqCst) {
        return Ok("Уже запущено".to_string());
    }

    *state.source_lang.lock().unwrap() = source_lang.clone();
    *state.target_lang.lock().unwrap() = target_lang.clone();
    state.audio_buffer.lock().unwrap().clear();
    state.inbound_audio_buffer.lock().unwrap().clear();

    let state_worker = Arc::new(BridgeStateWorker {
        audio_buffer: state.audio_buffer.clone(),
        inbound_audio_buffer: state.inbound_audio_buffer.clone(),
        is_running: state.is_running.clone(),
        source_lang: state.source_lang.clone(),
        target_lang: state.target_lang.clone(),
    });

    std::thread::spawn(move || {
        let host = cpal::default_host();
        let device = mic_device_name
            .and_then(|n| find_input_device_by_name(&host, &n))
            .or_else(|| host.default_input_device());
        let device = match device {
            Some(d) => d,
            None => {
                eprintln!("Нет микрофона");
                return;
            }
        };
        let config: cpal::StreamConfig = match device.default_input_config() {
            Ok(c) => c.into(),
            Err(e) => {
                eprintln!("Ошибка конфигурации микрофона: {}", e);
                return;
            }
        };

        let input_rate = config.sample_rate.0;
        let channels = config.channels as usize;
        let buffer = Arc::clone(&state_worker.audio_buffer);

        let stream = match device.build_input_stream(
            &config,
            move |data: &[f32], _: &cpal::InputCallbackInfo| {
                let mono_16k = resample_to_16k_mono(data, channels, input_rate);
                let mut buf = buffer.lock().unwrap();
                buf.extend(mono_16k);
                if buf.len() > 16000 * 10 {
                    buf.drain(..16000 * 5);
                }
            },
            |err| eprintln!("Ошибка записи микрофона: {:?}", err),
            None,
        ) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Ошибка потока микрофона: {}", e);
                return;
            }
        };
        if stream.play().is_err() {
            eprintln!("Ошибка play микрофона");
            return;
        }

        let inbound_stream_handle: Option<cpal::Stream> = if call_mode {
            inbound_device_name.and_then(|inbound_name| {
                let host2 = cpal::default_host();
                let inbound_device = find_input_device_by_name(&host2, &inbound_name)?;
                let inbound_config: cpal::StreamConfig =
                    inbound_device.default_input_config().ok()?.into();
                let in_rate = inbound_config.sample_rate.0;
                let in_ch = inbound_config.channels as usize;
                let in_buf = Arc::clone(&state_worker.inbound_audio_buffer);
                let s = inbound_device
                    .build_input_stream(
                        &inbound_config,
                        move |data: &[f32], _: &cpal::InputCallbackInfo| {
                            let mono_16k = resample_to_16k_mono(data, in_ch, in_rate);
                            let mut buf = in_buf.lock().unwrap();
                            buf.extend(mono_16k);
                            if buf.len() > 16000 * 10 {
                                buf.drain(..16000 * 5);
                            }
                        },
                        |err| eprintln!("Ошибка записи inbound: {:?}", err),
                        None,
                    )
                    .ok()?;
                if s.play().is_err() {
                    eprintln!("Ошибка play inbound");
                    return None;
                }
                eprintln!("[Bridge] Inbound поток запущен: {}", inbound_name);
                Some(s)
            })
        } else {
            None
        };

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(pipeline_loop(app, state_worker));
        drop(inbound_stream_handle);
        drop(stream);
    });

    let msg = if call_mode {
        format!(
            "🎤 Режим созвона: {} → {} (микрофон → перевод в звонок; голос собеседника → перевод вам)",
            source_lang, target_lang
        )
    } else {
        format!("🎤 Запись: {} → {}, 16 кГц", source_lang, target_lang)
    };
    Ok(msg)
}

struct BridgeStateWorker {
    audio_buffer: Arc<Mutex<Vec<i16>>>,
    inbound_audio_buffer: Arc<Mutex<Vec<i16>>>,
    is_running: Arc<AtomicBool>,
    source_lang: Arc<Mutex<String>>,
    target_lang: Arc<Mutex<String>>,
}

/// RMS амплитуды сэмплов (i16). Используется для детекции тишины.
fn rms_i16(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: i64 = samples.iter().map(|&s| s as i64 * s as i64).sum();
    ((sum_sq as f64) / (samples.len() as f64)).sqrt()
}

async fn pipeline_loop(app: AppHandle, state: Arc<BridgeStateWorker>) {
    let mut tick = interval(Duration::from_millis(400));
    const CHUNK_SAMPLES: usize = 16000 * 500 / 1000;
    const SILENCE_THRESHOLD: f64 = 800.0;
    const MIN_PHRASE_SAMPLES: usize = 16000 * 2;
    const MAX_PHRASE_SAMPLES: usize = 16000 * 12;

    let mut phrase_buffer: Vec<i16> = Vec::new();
    let mut inbound_phrase_buffer: Vec<i16> = Vec::new();

    loop {
        tick.tick().await;
        if !state.is_running.load(Ordering::SeqCst) {
            break;
        }

        let source = state.source_lang.lock().unwrap().clone();
        let target = state.target_lang.lock().unwrap().clone();

        // --- Outbound: микрофон → перевод → TTS ---
        let chunk = {
            let mut buf = state.audio_buffer.lock().unwrap();
            let take = CHUNK_SAMPLES.min(buf.len());
            if take > 0 {
                buf.drain(..take).collect::<Vec<_>>()
            } else {
                Vec::new()
            }
        };

        if !chunk.is_empty() {
            let rms = rms_i16(&chunk);
            let is_silence = rms < SILENCE_THRESHOLD;

            if is_silence {
                if phrase_buffer.len() >= MIN_PHRASE_SAMPLES {
                    let to_send = std::mem::take(&mut phrase_buffer);
                    let text = run_stt(&to_send, &source);
                    let text = text.trim();
                    if !text.is_empty() {
                        eprintln!("[Bridge] Outbound по паузе: {} сэмплов -> \"{}\"", to_send.len(), text);
                        let text_owned = text.to_string();
                        let text_for_entry = text_owned.clone();
                        let source_c = source.clone();
                        let target_c = target.clone();
                        let translated = tokio::task::spawn_blocking(move || {
                            translate_phrase(&text_owned, &source_c, &target_c)
                        })
                        .await
                        .unwrap_or_else(|_| format!("[Перевод {}→{}] {}", source, target, text_for_entry));
                        run_tts(&translated, &target);
                        let entry = TranslationEntry {
                            original: text_for_entry,
                            translated: translated.clone(),
                            time: chrono_lite(),
                            direction: "outbound".to_string(),
                        };
                        let _ = app.emit("translation", &entry);
                    }
                }
            } else {
                phrase_buffer.extend(&chunk);
                if phrase_buffer.len() >= MAX_PHRASE_SAMPLES {
                    let to_send = std::mem::take(&mut phrase_buffer);
                    let text = run_stt(&to_send, &source);
                    let text = text.trim();
                    if !text.is_empty() {
                        eprintln!("[Bridge] Outbound по лимиту: {} сэмплов -> \"{}\"", to_send.len(), text);
                        let text_owned = text.to_string();
                        let text_for_entry = text_owned.clone();
                        let source_c = source.clone();
                        let target_c = target.clone();
                        let translated = tokio::task::spawn_blocking(move || {
                            translate_phrase(&text_owned, &source_c, &target_c)
                        })
                        .await
                        .unwrap_or_else(|_| format!("[Перевод {}→{}] {}", source, target, text_for_entry));
                        run_tts(&translated, &target);
                        let entry = TranslationEntry {
                            original: text_for_entry,
                            translated: translated.clone(),
                            time: chrono_lite(),
                            direction: "outbound".to_string(),
                        };
                        let _ = app.emit("translation", &entry);
                    }
                }
            }
        }

        // --- Inbound: голос собеседника (target lang) → перевод в source → TTS вам ---
        let in_chunk = {
            let mut buf = state.inbound_audio_buffer.lock().unwrap();
            let take = CHUNK_SAMPLES.min(buf.len());
            if take > 0 {
                buf.drain(..take).collect::<Vec<_>>()
            } else {
                Vec::new()
            }
        };

        if !in_chunk.is_empty() {
            let rms = rms_i16(&in_chunk);
            let is_silence = rms < SILENCE_THRESHOLD;

            if is_silence {
                if inbound_phrase_buffer.len() >= MIN_PHRASE_SAMPLES {
                    let to_send = std::mem::take(&mut inbound_phrase_buffer);
                    let text = run_stt(&to_send, &target);
                    let text = text.trim();
                    if !text.is_empty() {
                        eprintln!("[Bridge] Inbound по паузе: {} сэмплов -> \"{}\"", to_send.len(), text);
                        let text_owned = text.to_string();
                        let text_for_entry = text_owned.clone();
                        let target_c = target.clone();
                        let source_c = source.clone();
                        let translated = tokio::task::spawn_blocking(move || {
                            translate_phrase(&text_owned, &target_c, &source_c)
                        })
                        .await
                        .unwrap_or_else(|_| format!("[Перевод {}→{}] {}", target, source, text_for_entry));
                        run_tts(&translated, &source);
                        let entry = TranslationEntry {
                            original: text_for_entry,
                            translated: translated.clone(),
                            time: chrono_lite(),
                            direction: "inbound".to_string(),
                        };
                        let _ = app.emit("translation", &entry);
                    }
                }
            } else {
                inbound_phrase_buffer.extend(&in_chunk);
                if inbound_phrase_buffer.len() >= MAX_PHRASE_SAMPLES {
                    let to_send = std::mem::take(&mut inbound_phrase_buffer);
                    let text = run_stt(&to_send, &target);
                    let text = text.trim();
                    if !text.is_empty() {
                        eprintln!("[Bridge] Inbound по лимиту: {} сэмплов -> \"{}\"", to_send.len(), text);
                        let text_owned = text.to_string();
                        let text_for_entry = text_owned.clone();
                        let target_c = target.clone();
                        let source_c = source.clone();
                        let translated = tokio::task::spawn_blocking(move || {
                            translate_phrase(&text_owned, &target_c, &source_c)
                        })
                        .await
                        .unwrap_or_else(|_| format!("[Перевод {}→{}] {}", target, source, text_for_entry));
                        run_tts(&translated, &source);
                        let entry = TranslationEntry {
                            original: text_for_entry,
                            translated: translated.clone(),
                            time: chrono_lite(),
                            direction: "inbound".to_string(),
                        };
                        let _ = app.emit("translation", &entry);
                    }
                }
            }
        }
    }
}

/// Конвертирует сырой ввод (любая частота, моно/стерео) в 16 кГц моно i16 для Vosk.
fn resample_to_16k_mono(data: &[f32], channels: usize, input_rate: u32) -> Vec<i16> {
    const OUT_RATE: u32 = 16000;
    if data.is_empty() {
        return Vec::new();
    }
    let frames = data.len() / channels.max(1);
    let mono: Vec<f32> = if channels <= 1 {
        data.to_vec()
    } else {
        (0..frames)
            .map(|i| {
                let start = i * channels;
                data[start..start + channels].iter().sum::<f32>() / channels as f32
            })
            .collect()
    };
    if input_rate == 0 {
        return Vec::new();
    }
    let out_len = (frames as u64 * OUT_RATE as u64 / input_rate as u64) as usize;
    if out_len == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(out_len);
    for j in 0..out_len {
        let src_idx = j as f64 * (frames - 1) as f64 / (out_len - 1).max(1) as f64;
        let i0 = src_idx as usize;
        let i1 = (i0 + 1).min(frames - 1);
        let frac = (src_idx - i0 as f64) as f32;
        let s = mono[i0] * (1.0 - frac) + mono[i1] * frac;
        out.push((s * 32767.0).clamp(-32768.0, 32767.0) as i16);
    }
    out
}

fn chrono_lite() -> String {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let secs = t.as_secs();
    let h = (secs / 3600) % 24;
    let m = (secs / 60) % 60;
    let s = secs % 60;
    format!("{:02}:{:02}:{:02}", h, m, s)
}

#[tauri::command]
fn stop_recording(state: tauri::State<BridgeState>) -> Result<String, String> {
    state.is_running.store(false, Ordering::SeqCst);
    Ok("🛑 Запись остановлена".to_string())
}

#[tauri::command]
fn get_resources_path(app: AppHandle) -> Result<String, String> {
    let path = app
        .path()
        .resource_dir()
        .map_err(|e| e.to_string())?
        .display()
        .to_string();
    Ok(path)
}

#[tauri::command]
fn demo_phrase(app: AppHandle, args: DemoPhraseArgs) -> Result<(), String> {
    let target_lang = args.target_lang.as_str();
    let text = if target_lang == "ru" {
        "Привет, это тест синтеза речи."
    } else {
        "Hello, this is a speech synthesis test."
    };
    let entry = TranslationEntry {
        original: "[демо]".to_string(),
        translated: text.to_string(),
        time: chrono_lite(),
        direction: "outbound".to_string(),
    };
    let _ = app.emit("translation", &entry);
    pipeline::run_tts(text, target_lang);
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(BridgeState {
            audio_buffer: Arc::new(Mutex::new(Vec::new())),
            inbound_audio_buffer: Arc::new(Mutex::new(Vec::new())),
            is_running: Arc::new(AtomicBool::new(false)),
            source_lang: Arc::new(Mutex::new("en".to_string())),
            target_lang: Arc::new(Mutex::new("ru".to_string())),
        })
        .invoke_handler(tauri::generate_handler![
            start_recording,
            stop_recording,
            get_resources_path,
            get_audio_input_devices,
            get_audio_output_devices,
            demo_phrase,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
