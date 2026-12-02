//! Проверка движка распознавания приложения целиком (0.4.16, переход на GigaAM v4): скачать модель тем же загрузчиком, что
//! приложение, в пустую папку, проверить файлы, загрузить и расшифровать куски звука через ParakeetEngine::transcribe_audio.
//!
//! Запуск: engine_gigaam <пустая папка моделей> <куски.json (формат asr_compare)> <папка звука f32le 16 кГц моно> <итог.json>
use app_lib::parakeet_engine::{ModelStatus, ParakeetEngine, GIGAAM_MODEL};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (root, plan, audio_dir, out) = (&a[1], &a[2], &a[3], &a[4]);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let engine = ParakeetEngine::new_with_models_dir(Some(std::path::PathBuf::from(root))).expect("движок");
        let models = engine.discover_models().await.expect("модели");
        let names: Vec<String> = models.iter().map(|m| format!("{} {:?}", m.name, m.status)).collect();
        println!("модели до загрузки: {:?}", names);
        if !matches!(models.iter().find(|m| m.name == GIGAAM_MODEL).map(|m| &m.status), Some(ModelStatus::Available)) {
            let t = std::time::Instant::now();
            let last = std::sync::Arc::new(std::sync::Mutex::new(0u8));
            let l2 = last.clone();
            engine
                .download_model_detailed(GIGAAM_MODEL, Some(Box::new(move |p| {
                    let mut g = l2.lock().unwrap();
                    if p.percent >= *g + 20 || p.percent == 100 {
                        *g = p.percent;
                        println!("  загрузка {}%: {:.0} из {:.0} МБ, {:.1} МБ/с", p.percent, p.downloaded_mb, p.total_mb, p.speed_mbps);
                    }
                })))
                .await
                .expect("загрузка");
            println!("скачано за {:.0} с", t.elapsed().as_secs_f64());
        }
        let models = engine.discover_models().await.expect("модели");
        let st = models.iter().find(|m| m.name == GIGAAM_MODEL).map(|m| m.status.clone());
        println!("GigaAM после загрузки: {:?}", st);
        engine.load_model(GIGAAM_MODEL).await.expect("загрузка модели в память");
        let d: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(plan).unwrap()).unwrap();
        let mut files = Vec::new();
        for f in d["files"].as_array().unwrap() {
            let name = std::path::Path::new(f["file"].as_str().unwrap()).file_name().unwrap().to_string_lossy().to_string();
            let bytes = std::fs::read(format!("{}/{}", audio_dir, name)).expect("звук");
            let samples: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            let t = std::time::Instant::now();
            let mut chunks = Vec::new();
            for c in f["chunks"].as_array().unwrap() {
                let (s, e) = (c["start"].as_f64().unwrap(), c["end"].as_f64().unwrap());
                let piece = samples[(s * 16000.0) as usize..((e * 16000.0) as usize).min(samples.len())].to_vec();
                let text = engine.transcribe_audio(piece).await.expect("расшифровка");
                chunks.push(serde_json::json!({ "start": s, "end": e, "text": text }));
            }
            println!("{}: {:.1} с", name, t.elapsed().as_secs_f64());
            files.push(serde_json::json!({ "file": name, "chunks": chunks }));
        }
        std::fs::write(out, serde_json::to_string_pretty(&serde_json::json!({ "files": files })).unwrap()).unwrap();
    });
}
