//! GigaAM v4 (Сбер, MIT) - модель распознавания приложения с 0.4.16 вместо Parakeet TDT 0.6b v3.
//!
//! Замер 01.12.2026 на 169 минутах реальных встреч: в спорных местах слепая оценка - 75 мест лучше против 14 хуже,
//! независимый Whisper в 67% решённых споров за GigaAM; короткие реплики (до 2 с) она не теряет (1 пустая из 170 против
//! 22 у Parakeet), имена и названия искажает вдвое реже. Модель вдвое меньше (253 МБ против 670), процессору в 3 раза
//! легче, памяти нужно 0,9 ГБ вместо 2,5. Слабость - английские сокращения пишет кириллицей; их возвращает вычитка.
//!
//! Файлы - официальный экспорт Сбера в ONNX (энкодер + жадный декодер-граф `advance`) с int8-квантизацией onnxruntime,
//! лежат в выпуске `models-gigaam-v4` репозитория приложения. Предобработка - своя (64 мел-полосы HTK, окно Ханна 320,
//! шаг 160, логарифм) - сверена дословно с официальной: текст fp32 совпал на 22 642 словах из 22 642.
//!
//! Модель полного контекста обучена на кусках до 30 с: реплику длиннее 25 с режем по самому тихому месту.

use super::model::ParakeetError;
use ort::execution_providers::CPUExecutionProvider;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::TensorRef;
use std::path::Path;
use std::sync::Arc;

pub const ENCODER_FILE: &str = "rnnt_encoder.int8.onnx";
pub const ADVANCE_FILE: &str = "rnnt_advance.int8.onnx";
pub const VOCAB_FILE: &str = "vocab_e2e.txt";
/// Файлы модели и их точные размеры (байт) - для загрузки и проверки целостности.
pub const FILES: [(&str, u64); 3] = [(ENCODER_FILE, 240_476_065), (ADVANCE_FILE, 12_797_981), (VOCAB_FILE, 5_961)];

const RATE: usize = 16_000;
const N_FFT: usize = 320;
const HOP: usize = 160;
const MELS: usize = 64;
/// Реплика длиннее режется на куски: ищем тихое место между MIN_PIECE и MAX_PIECE секунд от начала куска.
const MAX_PIECE_SEC: f64 = 25.0;
const MIN_PIECE_SEC: f64 = 15.0;
const FRAME: usize = RATE / 50;
const QUIET_FRAMES: usize = 15;

fn invalid(msg: String) -> ParakeetError {
    ParakeetError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, msg))
}

fn hz2mel(f: f64) -> f64 {
    2595.0 * (1.0 + f / 700.0).log10()
}

fn mel2hz(m: f64) -> f64 {
    700.0 * (10f64.powf(m / 2595.0) - 1.0)
}

/// Мел-банк [полоса][частота]: 64 треугольника шкалы HTK от 0 до 8000 Гц, без нормировки (как в config.json модели).
pub(crate) fn mel_bank() -> Vec<Vec<f32>> {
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

/// Число кадров признаков для куска (без выравнивания по центру, как у модели).
pub(crate) fn frames_for(samples: usize) -> usize {
    if samples < N_FFT {
        0
    } else {
        1 + (samples - N_FFT) / HOP
    }
}

/// Границы кусков (в отсчётах) для длинной реплики: каждый раз - середина самого тихого места в окне 15-25 с.
pub(crate) fn pieces(samples: &[f32]) -> Vec<(usize, usize)> {
    let max = (MAX_PIECE_SEC * RATE as f64) as usize;
    if samples.len() <= max {
        return vec![(0, samples.len())];
    }
    let energy: Vec<f64> = samples
        .chunks(FRAME)
        .map(|f| f.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>() / f.len() as f64)
        .collect();
    let frames = |sec: f64| (sec * RATE as f64 / FRAME as f64) as usize;
    let mut cuts = vec![0usize];
    let mut at = 0usize;
    while (energy.len() - at) * FRAME > max {
        let (lo, hi) = (at + frames(MIN_PIECE_SEC), (at + frames(MAX_PIECE_SEC)).min(energy.len()));
        let mut best = (f64::MAX, lo);
        for i in lo..hi.saturating_sub(QUIET_FRAMES).max(lo + 1) {
            let e: f64 = energy[i..(i + QUIET_FRAMES).min(energy.len())].iter().sum();
            if e < best.0 {
                best = (e, i + QUIET_FRAMES / 2);
            }
        }
        at = best.1.min(energy.len());
        cuts.push((at * FRAME).min(samples.len()));
    }
    cuts.push(samples.len());
    cuts.dedup();
    cuts.windows(2).map(|w| (w[0], w[1])).filter(|(a, b)| b > a).collect()
}

/// Текст из кусков словаря: «▁» - пробел, <unk> пропускаем; тире - как во всём приложении, дефисом.
pub(crate) fn detokenize(vocab: &[String], ids: &[i64]) -> String {
    let mut text = String::new();
    for &id in ids {
        if id <= 0 {
            continue; // 0 - <unk>, отрицательные - заполнение графа
        }
        if let Some(piece) = vocab.get(id as usize) {
            text.push_str(&piece.replace('\u{2581}', " "));
        }
    }
    tidy(&text)
}

/// Чистка текста: длинные тире -> дефис, лишние пробелы.
pub(crate) fn tidy(text: &str) -> String {
    text.replace(['\u{2014}', '\u{2013}'], "-").split_whitespace().collect::<Vec<_>>().join(" ")
}

pub struct GigaamModel {
    encoder: Session,
    advance: Session,
    vocab: Vec<String>,
    bank: Vec<Vec<f32>>,
    window: Vec<f32>,
    fft: Arc<dyn realfft::RealToComplex<f32>>,
}

impl GigaamModel {
    pub fn new<P: AsRef<Path>>(dir: P) -> Result<Self, ParakeetError> {
        let dir = dir.as_ref();
        let session = |name: &str| -> Result<Session, ParakeetError> {
            log::info!("Loading GigaAM model part {}...", name);
            Ok(Session::builder()?
                .with_optimization_level(GraphOptimizationLevel::Level3)?
                .with_execution_providers(vec![CPUExecutionProvider::default().build()])?
                .commit_from_file(dir.join(name))?)
        };
        let encoder = session(ENCODER_FILE)?;
        let advance = session(ADVANCE_FILE)?;
        let vocab: Vec<String> =
            std::fs::read_to_string(dir.join(VOCAB_FILE))?.lines().map(|l| l.to_string()).collect();
        if vocab.len() < 100 {
            return Err(invalid(format!("словарь GigaAM слишком короткий: {} строк", vocab.len())));
        }
        let window =
            (0..N_FFT).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / N_FFT as f64).cos()) as f32).collect();
        let fft = realfft::RealFftPlanner::<f32>::new().plan_fft_forward(N_FFT);
        log::info!("GigaAM v4 loaded: vocabulary {} pieces", vocab.len());
        Ok(Self { encoder, advance, vocab, bank: mel_bank(), window, fft })
    }

    /// Логарифм мел-спектра [MELS x кадров] (окно Ханна, мощность, отсечка 1e-9..1e6 - как SpecScaler модели).
    fn features(&self, x: &[f32]) -> (Vec<f32>, usize) {
        let n = frames_for(x.len());
        let mut out = vec![0f32; MELS * n];
        let (mut buf, mut spec) = (self.fft.make_input_vec(), self.fft.make_output_vec());
        let mut pow = vec![0f32; spec.len()];
        for t in 0..n {
            for i in 0..N_FFT {
                buf[i] = x[t * HOP + i] * self.window[i];
            }
            if self.fft.process(&mut buf, &mut spec).is_err() {
                continue;
            }
            for (p, c) in pow.iter_mut().zip(spec.iter()) {
                *p = c.norm_sqr();
            }
            for (m, w) in self.bank.iter().enumerate() {
                let e: f32 = w.iter().zip(&pow).map(|(a, b)| a * b).sum();
                out[m * n + t] = e.clamp(1e-9, 1e6).ln();
            }
        }
        (out, n)
    }

    fn transcribe_piece(&mut self, x: &[f32]) -> Result<String, ParakeetError> {
        let (feat, n) = self.features(x);
        if n == 0 {
            return Ok(String::new());
        }
        let lens = [n as i64];
        let fv = TensorRef::from_array_view(([1usize, MELS, n], feat.as_slice()))?;
        let lv = TensorRef::from_array_view(([1usize], lens.as_slice()))?;
        let r = self.encoder.run(ort::inputs!["audio_signal" => fv, "length" => lv])?;
        let (_, enc_len) = r["encoded_len"].try_extract_tensor::<i64>()?;
        let (shape, heads) = r["head_outputs"].try_extract_tensor::<f32>()?;
        let shape: Vec<usize> = shape.iter().map(|v| *v as usize).collect();
        let (heads, enc_len) = (heads.to_vec(), enc_len.to_vec());
        drop(r);
        let p = TensorRef::from_array_view((shape, heads.as_slice()))?;
        let l = TensorRef::from_array_view(([1usize], enc_len.as_slice()))?;
        let r = self.advance.run(ort::inputs!["projected" => p, "lengths" => l])?;
        let (ts, tokens) = r["tokens"].try_extract_tensor::<i64>()?;
        if ts.len() != 3 {
            return Err(invalid(format!("неожиданная форма выхода декодера: {:?}", ts)));
        }
        // [шаги, головы (0 - e2e: знаки и числа, 1 - raw), партия] -> токены головы e2e.
        let (steps, heads_n, batch) = (ts[0] as usize, ts[1] as usize, ts[2] as usize);
        let ids: Vec<i64> = (0..steps).map(|s| tokens[s * heads_n * batch]).collect();
        Ok(detokenize(&self.vocab, &ids))
    }

    /// Расшифровать реплику (16 кГц, моно). Длинная режется по тихим местам, тексты кусков склеиваются.
    pub fn transcribe_samples(&mut self, samples: Vec<f32>) -> Result<String, ParakeetError> {
        let mut parts = Vec::new();
        for (a, b) in pieces(&samples) {
            let t = self.transcribe_piece(&samples[a..b])?;
            if !t.is_empty() {
                parts.push(t);
            }
        }
        Ok(parts.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mel_bank_covers_all_bands() {
        let bank = mel_bank();
        assert_eq!(bank.len(), MELS);
        assert!(bank.iter().all(|b| b.len() == N_FFT / 2 + 1));
        assert!(bank.iter().all(|b| b.iter().all(|v| *v >= 0.0) && b.iter().any(|v| *v > 0.0)));
    }

    #[test]
    fn frames_like_the_model() {
        assert_eq!(frames_for(100), 0);
        assert_eq!(frames_for(320), 1);
        assert_eq!(frames_for(16_000), 99); // 1 с
    }

    #[test]
    fn long_reply_is_cut_at_quiet_place() {
        // 40 с «речи» (шум) с тишиной на 20-й секунде - режется там, кусков два, каждый не длиннее 25 с.
        let mut x: Vec<f32> = (0..RATE * 40).map(|i| ((i * 7919) % 1000) as f32 / 1000.0 - 0.5).collect();
        for v in &mut x[RATE * 20..RATE * 20 + RATE / 2] {
            *v = 0.0;
        }
        let p = pieces(&x);
        assert_eq!(p.len(), 2);
        assert!(p.iter().all(|(a, b)| b - a <= RATE * 25));
        assert!((p[0].1 as f64 / RATE as f64 - 20.25).abs() < 0.5, "разрез на {:?}", p[0].1 as f64 / RATE as f64);
        // Короткая реплика - одним куском.
        assert_eq!(pieces(&x[..RATE * 10]), vec![(0, RATE * 10)]);
    }

    #[test]
    fn text_from_pieces() {
        let vocab: Vec<String> = ["<unk>", "\u{2581}при", "вет", "\u{2581}\u{2014}", "\u{2581}мир"].iter().map(|s| s.to_string()).collect();
        assert_eq!(detokenize(&vocab, &[1, 2, 3, 4, -1, 0]), "привет - мир");
        assert_eq!(tidy("  Да — нет –  может  "), "Да - нет - может");
    }

    /// Проверка на настоящей модели: INSAPP_GIGAAM_DIR=<папка модели> cargo test --lib gigaam -- --ignored
    #[test]
    #[ignore]
    fn real_model_hears_silence_as_nothing() {
        let Ok(dir) = std::env::var("INSAPP_GIGAAM_DIR") else { return };
        let mut m = GigaamModel::new(dir).expect("модель");
        assert_eq!(m.transcribe_samples(vec![0.0; RATE * 2]).expect("расшифровка").trim(), "");
    }
}
