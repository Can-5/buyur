//! Listens until the person stops talking, and turns it into text on this computer.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

const RATE: usize = 16_000;
/// 50 ms.
const STEP: usize = RATE / 20;

pub struct Model {
    pub file: &'static str,
    pub sha: &'static str,
    pub size: u64,
}
pub const SMALL: Model = Model {
    file: "ggml-small-q5_1.bin",
    sha: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
    size: 190_085_487,
};
pub const LARGE: Model = Model {
    file: "ggml-large-v3-turbo-q5_0.bin",
    sha: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
    size: 574_041_195,
};

/// Finds the end of a sentence by loudness against the noise of the room.
#[derive(Default)]
pub struct Endpoint {
    floor: f32,
    steps: usize,
    loud: usize,
    quiet: usize,
    pub spoke: bool,
}

impl Endpoint {
    /// Takes the loudness of the next 50 ms, and says whether the sentence is over.
    pub fn push(&mut self, rms: f32) -> bool {
        self.steps += 1;
        if self.steps == 1 {
            self.floor = rms.clamp(0.0005, 0.02);
        }
        let speech = rms > (self.floor * 3.).max(0.0016);
        // The floor follows quiet passages fast and loud ones hardly at all.
        if !speech {
            self.floor = self.floor * 0.9 + rms.max(0.0005) * 0.1;
        }
        if speech {
            self.loud += 1;
            self.quiet = 0;
            if self.loud >= 4 {
                self.spoke = true;
            }
        } else {
            self.quiet += 1;
            if !self.spoke && self.quiet > 4 {
                self.loud = 0;
            }
        }
        let seconds = self.steps as f32 / 20.;
        self.spoke && self.quiet >= 18 || !self.spoke && seconds > 7. || seconds > 28.
    }
}

pub fn loudness(s: &[f32]) -> f32 {
    (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt()
}

/// Raw 16-bit samples in, one sentence out. None when nobody spoke.
pub async fn sentence(
    mut from: impl AsyncRead + Unpin,
    mut level: impl FnMut(f32),
) -> Result<Option<Vec<f32>>> {
    let (mut all, mut end, mut raw, mut peak) =
        (vec![], Endpoint::default(), vec![0u8; STEP * 2], 0.006f32);
    loop {
        match tokio::time::timeout(Duration::from_secs(3), from.read_exact(&mut raw)).await {
            Ok(Ok(_)) => {}
            Ok(Err(_)) if end.spoke => return Ok(Some(all)),
            _ => bail!("Mikrofondan ses gelmiyor."),
        }
        let step: Vec<f32> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b) as f32 / 32768.)
            .collect();
        let rms = loudness(&step);
        // Shown against the loudest so far: microphones differ a lot.
        peak = peak.max(rms);
        level(rms / peak);
        all.extend(step);
        if end.push(rms) {
            return Ok(end.spoke.then_some(all));
        }
    }
}

pub async fn microphone(level: impl FnMut(f32)) -> Result<Option<Vec<f32>>> {
    let mut child = tokio::process::Command::new("pw-record")
        .args([
            "--raw",
            "--rate",
            "16000",
            "--channels",
            "1",
            "--format",
            "s16",
            "--latency",
            "50ms",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("pw-record bulunamadı (pipewire-utils)")?;
    let out = child.stdout.take().unwrap();
    let heard = sentence(out, level).await;
    let _ = child.kill().await;
    heard
}

/// Keeps the model in memory while it is in use, and lets it go after a while.
#[derive(Clone, Default)]
pub struct Whisper(Arc<Mutex<Option<(PathBuf, WhisperContext, Instant)>>>);

impl Whisper {
    pub async fn write(
        &self,
        model: PathBuf,
        language: String,
        mut sound: Vec<f32>,
    ) -> Result<String> {
        let me = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut slot = me.lock().unwrap_or_else(|e| e.into_inner());
            if slot.as_ref().is_none_or(|(p, ..)| *p != model) {
                whisper_rs::install_logging_hooks();
                *slot = Some((
                    model.clone(),
                    WhisperContext::new_with_params(&model, WhisperContextParameters::default())?,
                    Instant::now(),
                ));
            }
            let (_, context, used) = slot.as_mut().unwrap();
            *used = Instant::now();
            if sound.len() < RATE * 11 / 10 {
                sound.resize(RATE * 11 / 10, 0.);
            }
            let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            p.set_language(Some(&language));
            p.set_n_threads(
                std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).clamp(2, 8))
                    as i32,
            );
            // Without this the program works through 30 seconds of silence each time.
            p.set_audio_ctx((sound.len() as i32 / 320 + 128).min(1500));
            p.set_no_context(true);
            p.set_single_segment(true);
            p.set_suppress_nst(true);
            p.set_print_progress(false);
            p.set_print_realtime(false);
            p.set_print_special(false);
            p.set_print_timestamps(false);
            let mut state = context.create_state()?;
            state.full(p, &sound)?;
            Ok(clean(
                &state.as_iter().map(|s| s.to_string()).collect::<String>(),
            ))
        })
        .await?
    }

    pub fn forget_after(&self, idle: Duration) {
        if let Ok(mut s) = self.0.try_lock()
            && s.as_ref().is_some_and(|(.., t)| t.elapsed() > idle)
        {
            *s = None;
        }
    }
}

/// Whisper writes descriptions such as "(Müzik)" when it hears no words.
fn clean(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in s.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = i32::max(depth - 1, 0),
            '*' | '♪' => {}
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    // Typical inventions of the model over silence.
    if [
        "Altyazı M.K.",
        "İzlediğiniz için teşekkür ederim.",
        "İzlediğiniz için teşekkürler.",
        "Thank you.",
        "Thanks for watching!",
    ]
    .contains(&out.as_str())
    {
        String::new()
    } else {
        out
    }
}

/// Fetches a speech model once. Blocks; `told` gets the bytes so far and returns false to stop.
pub fn fetch(model: &Model, dir: &Path, mut told: impl FnMut(u64) -> bool) -> Result<PathBuf> {
    use std::io::{Read, Write};
    let path = dir.join(model.file);
    if path.metadata().is_ok_and(|m| m.len() == model.size) {
        return Ok(path);
    }
    std::fs::create_dir_all(dir)?;
    let part = path.with_extension("part");
    let mut from = ureq::get(format!(
        "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{}",
        model.file
    ))
    .call()
    .context("Ses modeli indirilemedi")?
    .into_body()
    .into_reader();
    let (mut to, mut hash, mut n, mut buffer) = (
        std::fs::File::create(&part)?,
        Sha256::new(),
        0u64,
        vec![0u8; 1 << 17],
    );
    loop {
        let k = from.read(&mut buffer).context("İndirme yarıda kaldı")?;
        if k == 0 {
            break;
        }
        to.write_all(&buffer[..k])?;
        hash.update(&buffer[..k]);
        n += k as u64;
        if n > model.size || !told(n) {
            let _ = std::fs::remove_file(&part);
            bail!("İndirme durduruldu.");
        }
    }
    to.sync_all()?;
    let sha: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if sha != model.sha {
        let _ = std::fs::remove_file(&part);
    }
    ensure!(
        sha == model.sha,
        "İnen dosya beklenen dosya değil, silindi."
    );
    std::fs::rename(part, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(parts: &[(f32, f32)]) -> Vec<u8> {
        let mut n = 0u32;
        parts
            .iter()
            .flat_map(|(seconds, loud)| {
                (0..(seconds * RATE as f32) as usize)
                    .map(|_| {
                        n = n.wrapping_mul(1664525).wrapping_add(1013904223);
                        ((n >> 16) as f32 / 32768. - 1.) * loud
                    })
                    .collect::<Vec<_>>()
            })
            .flat_map(|x| ((x * 32767.) as i16).to_le_bytes())
            .collect()
    }
    async fn seconds(parts: &[(f32, f32)]) -> Option<f32> {
        sentence(&sound(parts)[..], |_| {})
            .await
            .unwrap()
            .map(|s| s.len() as f32 / RATE as f32)
    }

    #[tokio::test]
    async fn a_sentence_ends_with_quiet() {
        // A short breath does not end it, a second of quiet does. The same in a noisy room.
        for noise in [0.0005, 0.004] {
            let n = seconds(&[
                (0.5, noise),
                (1., 0.2),
                (0.4, noise),
                (1., 0.2),
                (5., noise),
            ])
            .await
            .unwrap();
            assert!((3.7..4.1).contains(&n), "{n}");
        }
        assert_eq!(seconds(&[(9., 0.001)]).await, None);
        // A knock on the table is not speech.
        assert_eq!(
            seconds(&[(0.5, 0.001), (0.1, 0.5), (9., 0.001)]).await,
            None
        );
        assert!(sentence(&[][..], |_| {}).await.is_err());
    }

    #[test]
    fn made_up_words_are_dropped() {
        assert_eq!(
            (
                clean(" (Müzik) "),
                clean("*yükseliş*"),
                clean("[SES] Dosyayı  aç."),
                clean("Altyazı M.K.")
            ),
            (
                String::new(),
                "yükseliş".into(),
                "Dosyayı aç.".into(),
                String::new()
            )
        );
    }
}
