//! Проба GigaAM v4 (Сбер, ONNX int8) на движке приложения (ort) - без правок приложения: мел-спектр, энкодер, жадный
//! декодер-граф и словарь. Текст сверяется с эталонным прогоном на Python (01.12.2026, замер моделей распознавания).
//!
//! Запуск: gigaam_try <папка ONNX> <куски.json (формат asr_compare)> <папка звука f32le 16 кГц моно> <итог.json> [int8|fp32] [потоков]
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::TensorRef;
use std::time::Instant;

const RATE: f64 = 16_000.0;
const N_FFT: usize = 320;
const HOP: usize = 160;
const MELS: usize = 64;

fn hz2mel(f: f64) -> f64 {
    2595.0 * (1.0 + f / 700.0).log10()
}
fn mel2hz(m: f64) -> f64 {
    700.0 * (10f64.powf(m / 2595.0) - 1.0)
}

/// Мел-банк [полоса][частота]: 64 треугольника HTK от 0 до 8000 Гц, без нормировки.
fn mel_bank() -> Vec<Vec<f32>> {
    let bins = N_FFT / 2 + 1;
    let freqs: Vec<f64> = (0..bins).map(|i| 8000.0 * i as f64 / (bins - 1) as f64).collect();
    let (lo, hi) = (hz2mel(0.0), hz2mel(8000.0));
    let pts: Vec<f64> = (0..MELS + 2).map(|i| mel2hz(lo + (hi - lo) * i as f64 / (MELS + 1) as f64)).collect();
    (0..MELS)
        .map(|m| {
            freqs
                .iter()
                .map(|f| {
                    let up = (f - pts[m]) / (pts[m + 1] - pts[m]);
                    let dn = (pts[m + 2] - f) / (pts[m + 2] - pts[m + 1]);
                    up.min(dn).max(0.0) as f32
                })
                .collect()
        })
        .collect()
}

/// Логарифм мел-спектра: [MELS x кадров], как в предобработке модели (окно Ханна, степень 2, отсечка 1e-9..1e6).
fn features(x: &[f32], bank: &[Vec<f32>], fft: &std::sync::Arc<dyn realfft::RealToComplex<f32>>) -> (Vec<f32>, usize) {
    let win: Vec<f32> = (0..N_FFT).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / N_FFT as f64).cos()) as f32).collect();
    let n = 1 + (x.len() - N_FFT) / HOP;
    let mut out = vec![0f32; MELS * n];
    let (mut buf, mut spec) = (fft.make_input_vec(), fft.make_output_vec());
    for t in 0..n {
        for i in 0..N_FFT {
            buf[i] = x[t * HOP + i] * win[i];
        }
        fft.process(&mut buf, &mut spec).unwrap();
        let pow: Vec<f32> = spec.iter().map(|c| c.norm_sqr()).collect();
        for (m, w) in bank.iter().enumerate() {
            let e: f32 = w.iter().zip(&pow).map(|(a, b)| a * b).sum();
            out[m * n + t] = e.clamp(1e-9, 1e6).ln();
        }
    }
    (out, n)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (dir, plan, audio_dir, out) = (&a[1], &a[2], &a[3], &a[4]);
    let kind = a.get(5).map(|s| s.as_str()).unwrap_or("int8");
    let threads: usize = a.get(6).and_then(|s| s.parse().ok()).unwrap_or(4);
    let suf = if kind == "int8" { ".int8.onnx" } else { ".onnx" };
    let open = |name: &str| {
        Session::builder()
            .unwrap()
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .unwrap()
            .with_intra_threads(threads)
            .unwrap()
            .commit_from_file(format!("{}/{}{}", dir, name, suf))
            .unwrap_or_else(|e| panic!("{}: {}", name, e))
    };
    let (mut enc, mut adv) = (open("rnnt_encoder"), open("rnnt_advance"));
    let vocab: Vec<String> =
        std::fs::read_to_string(format!("{}/vocab_e2e.txt", dir)).expect("vocab").lines().map(|l| l.to_string()).collect();
    let bank = mel_bank();
    let fft = realfft::RealFftPlanner::<f32>::new().plan_fft_forward(N_FFT);
    let d: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(plan).unwrap()).unwrap();
    let mut files = Vec::new();
    for f in d["files"].as_array().unwrap() {
        let name = std::path::Path::new(f["file"].as_str().unwrap()).file_name().unwrap().to_string_lossy().to_string();
        let bytes = std::fs::read(format!("{}/{}", audio_dir, name)).expect("звук");
        let samples: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let t = Instant::now();
        let (mut chunks, mut speech) = (Vec::new(), 0.0);
        for c in f["chunks"].as_array().unwrap() {
            let (s, e) = (c["start"].as_f64().unwrap(), c["end"].as_f64().unwrap());
            speech += e - s;
            let x = &samples[(s * RATE).round() as usize..((e * RATE).round() as usize).min(samples.len())];
            let (feat, n) = features(x, &bank, &fft);
            let lens = [n as i64];
            let fv = TensorRef::from_array_view(([1usize, MELS, n], feat.as_slice())).unwrap();
            let lv = TensorRef::from_array_view(([1usize], lens.as_slice())).unwrap();
            let r = enc.run(ort::inputs![fv, lv]).expect("энкодер");
            let (elen_shape, elen) = r[0].try_extract_tensor::<i64>().unwrap();
            let (hs, hv) = r[1].try_extract_tensor::<f32>().unwrap();
            let (hshape, hdata): (Vec<usize>, Vec<f32>) = (hs.iter().map(|v| *v as usize).collect(), hv.to_vec());
            let el: Vec<i64> = elen.to_vec();
            let _ = elen_shape;
            drop(r);
            let p = TensorRef::from_array_view((hshape.clone(), hdata.as_slice())).unwrap();
            let l = TensorRef::from_array_view(([1usize], el.as_slice())).unwrap();
            let r = adv.run(ort::inputs![p, l]).expect("декодер");
            let (ts, toks) = r[0].try_extract_tensor::<i64>().unwrap();
            // [шаги, головы (0 - e2e), партия] -> номера токенов первой головы.
            let (steps, heads, batch) = (ts[0] as usize, ts[1] as usize, ts[2] as usize);
            let mut text = String::new();
            for st in 0..steps {
                let id = toks[st * heads * batch]; // голова 0, партия 0
                if id >= 0 {
                    if let Some(p) = vocab.get(id as usize) {
                        text.push_str(&p.replace('\u{2581}', " "));
                    }
                }
            }
            chunks.push(serde_json::json!({ "start": s, "end": e, "text": text.trim() }));
        }
        let run = t.elapsed().as_secs_f64();
        eprintln!("{}: {:.0} с звука за {:.1} с ({:.1}x)", name, speech, run, speech / run);
        files.push(serde_json::json!({ "file": name, "audio_sec": samples.len() as f64 / RATE, "run_sec": run, "chunks": chunks }));
    }
    std::fs::write(out, serde_json::to_string_pretty(&serde_json::json!({ "model_dir": dir, "kind": kind, "files": files })).unwrap()).unwrap();
}
