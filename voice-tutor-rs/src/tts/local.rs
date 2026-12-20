use anyhow::{anyhow, Result};
use std::io::Cursor;
use tokio::sync::mpsc;

use crate::tts::PcmChunk;

/// Offline zero-dependency local Windows SpeechSynthesizer (WinRT OneCore Neural/Chinese voice).
/// Runs completely in-process via Windows Runtime API and emits PCM directly into the audio player.
pub async fn synthesize_local(
    text: &str,
    voice_speed: f32,
    tx: mpsc::Sender<PcmChunk>,
) -> Result<()> {
    let text = text.to_string();
    let wav_bytes = tokio::task::spawn_blocking(move || synth_winrt_wav(&text, voice_speed)).await??;
    let chunk = decode_wav_bytes(&wav_bytes)?;
    let _ = tx.send(chunk).await;
    Ok(())
}

#[cfg(windows)]
fn synth_winrt_wav(text: &str, voice_speed: f32) -> Result<Vec<u8>> {
    use windows::core::HSTRING;
    use windows::Media::SpeechSynthesis::SpeechSynthesizer;
    use windows::Storage::Streams::DataReader;

    let synth = SpeechSynthesizer::new()?;
    // Select first Chinese voice if available
    if let Ok(voices) = SpeechSynthesizer::AllVoices() {
        for i in 0..voices.Size().unwrap_or(0) {
            if let Ok(v) = voices.GetAt(i) {
                if let Ok(lang) = v.Language() {
                    if lang.to_string().to_lowercase().starts_with("zh") {
                        let _ = synth.SetVoice(&v);
                        break;
                    }
                }
            }
        }
    }
    if let Ok(opts) = synth.Options() {
        // voice_speed matches Piper length_scale (0.85 = faster, 1.0 = normal, 1.2 = slower)
        let rate = (1.0 / voice_speed.clamp(0.5, 2.0)) as f64;
        let _ = opts.SetSpeakingRate(rate.clamp(0.5, 2.0));
    }

    let htext = HSTRING::from(text);
    let stream = synth.SynthesizeTextToStreamAsync(&htext)?.get()?;
    let size = stream.Size()? as u32;
    if size == 0 {
        return Err(anyhow!("Windows 本地语音合成返回空流"));
    }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    reader.LoadAsync(size)?.get()?;
    let mut buf = vec![0u8; size as usize];
    reader.ReadBytes(&mut buf)?;
    Ok(buf)
}

#[cfg(not(windows))]
fn synth_winrt_wav(_text: &str, _voice_speed: f32) -> Result<Vec<u8>> {
    Err(anyhow!("本地语音回退仅支持 Windows"))
}

fn decode_wav_bytes(wav: &[u8]) -> Result<PcmChunk> {
    let mut reader = hound::WavReader::new(Cursor::new(wav))?;
    let spec = reader.spec();
    let samples_raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            let scale = (1_i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.unwrap_or(0) as f32 / scale)
                .collect()
        }
        hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect(),
    };
    let channels = spec.channels.max(1) as usize;
    let mono = if channels == 1 {
        samples_raw
    } else {
        samples_raw
            .chunks_exact(channels)
            .map(|c| c.iter().sum::<f32>() / channels as f32)
            .collect()
    };
    Ok(PcmChunk {
        samples: mono,
        sample_rate: spec.sample_rate,
    })
}
