//! Прогон текущей модели распознавания на заданных кусках звука - коротких, какими они приходят в приложении
//! (01.12.2026, замер GigaAM v4; нарезка - границы реплик из базы, готовит отдельный скрипт). Итог - в формате
//! asr_compare.
//!
//! Запуск: asr_segments <папка модели> <segments.json> <папка звука f32le 16 кГц моно> <итог.json>
//!   ASR_STEP=0..4 - режим шага по кадрам, по умолчанию 3 - как в приложении.
use app_lib::parakeet_engine::ParakeetModel;
use std::time::Instant;

const RATE: f64 = 16_000.0;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!("asr_segments <папка модели> <segments.json> <папка звука> <итог.json>");
        std::process::exit(2);
    }
    let mut model = ParakeetModel::new(&a[1], true).expect("модель не загрузилась");
    model.set_step_mode(std::env::var("ASR_STEP").ok().and_then(|v| v.parse().ok()).unwrap_or(3));
    let plan: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&a[2]).expect("segments.json")).expect("json");
    let mut files = Vec::new();
    for (label, cuts) in plan.as_object().expect("объект") {
        let path = format!("{}/{}.f32", a[3], label);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("не прочитать {}: {}", path, e));
        let samples: Vec<f32> =
            bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let run = Instant::now();
        let mut chunks = Vec::new();
        let mut speech = 0.0;
        for c in cuts.as_array().expect("куски") {
            let (s, e) = (c[0].as_f64().unwrap(), c[1].as_f64().unwrap());
            speech += e - s;
            let piece = samples[(s * RATE).round() as usize..((e * RATE).round() as usize).min(samples.len())].to_vec();
            let text = match model.transcribe_samples(piece) {
                Ok(r) => r.text.trim().to_string(),
                Err(e) => format!("<ошибка: {}>", e),
            };
            chunks.push(serde_json::json!({ "start": s, "end": e, "text": text }));
        }
        let run_sec = run.elapsed().as_secs_f64();
        eprintln!("{}: {:.0} с звука за {:.1} с ({:.1}x)", label, speech, run_sec, speech / run_sec);
        files.push(serde_json::json!({ "file": format!("{}.f32", label), "audio_sec": samples.len() as f64 / RATE,
            "run_sec": run_sec, "chunks": chunks }));
    }
    let out = serde_json::json!({ "model_dir": a[1], "files": files });
    std::fs::write(&a[4], serde_json::to_string_pretty(&out).unwrap()).expect("итог");
}
