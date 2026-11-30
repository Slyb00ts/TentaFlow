// =============================================================================
// Plik: stt/audio.rs
// Opis: Dekoder audio - konwertuje WAV/MP3/OGG/surowe PCM na 16kHz mono f32,
//       format wymagany przez whisper.cpp.
// =============================================================================

use std::io::Cursor;

use anyhow::{bail, Context, Result};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// Docelowa czestotliwosc probkowania dla whisper.cpp
const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Rozpoznany format audio
enum AudioFormat {
    Wav,
    Ogg,
    Mp3,
    RawPcm16,
}

/// Dekoduje dane audio do 16kHz mono f32 PCM.
/// Rozpoznaje format po magic bytes: WAV, OGG, MP3.
/// Nierozpoznane dane traktuje jako surowe PCM 16-bit LE 16kHz mono.
pub fn decode_to_pcm_f32(data: &[u8]) -> Result<Vec<f32>> {
    if data.len() < 4 {
        bail!("Dane audio zbyt krótkie ({} bajtów)", data.len());
    }

    if let Some(container) = undecoded_container(data) {
        bail!("{container} audio is not decoded here; send WAV, MP3 or Ogg");
    }
    let format = detect_format(data);

    match format {
        AudioFormat::Wav | AudioFormat::Mp3 | AudioFormat::Ogg => decode_symphonia(data, &format),
        AudioFormat::RawPcm16 => decode_raw_pcm16(data),
    }
}

/// A container this decoder does not read, by its magic bytes. Without this
/// such an upload would be taken for raw PCM and transcribed as noise.
fn undecoded_container(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"fLaC") {
        return Some("FLAC");
    }
    if data.len() >= 8 && &data[4..8] == b"ftyp" {
        return Some("MP4/M4A");
    }
    if data.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return Some("WebM/Matroska");
    }
    None
}

/// Rozpoznaje format audio po magic bytes
fn detect_format(data: &[u8]) -> AudioFormat {
    // WAV: RIFF....WAVE
    if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WAVE" {
        return AudioFormat::Wav;
    }

    // OGG: OggS
    if data.len() >= 4 && &data[0..4] == b"OggS" {
        return AudioFormat::Ogg;
    }

    // MP3: ID3 tag
    if data.len() >= 3 && &data[0..3] == b"ID3" {
        return AudioFormat::Mp3;
    }

    // MP3: sync word (0xFF followed by 0xFA, 0xFB, 0xF2, 0xF3)
    if data.len() >= 2 && data[0] == 0xFF {
        match data[1] {
            0xFB | 0xFA | 0xF3 | 0xF2 => return AudioFormat::Mp3,
            _ => {}
        }
    }

    AudioFormat::RawPcm16
}

/// Dekoduje WAV/MP3/OGG przez symphonia
fn decode_symphonia(data: &[u8], format: &AudioFormat) -> Result<Vec<f32>> {
    let cursor = Cursor::new(data.to_vec());
    let mss = MediaSourceStream::new(Box::new(cursor), Default::default());

    let mut hint = Hint::new();
    match format {
        AudioFormat::Wav => hint.with_extension("wav"),
        AudioFormat::Mp3 => hint.with_extension("mp3"),
        AudioFormat::Ogg => hint.with_extension("ogg"),
        _ => &mut hint,
    };

    let mut format_reader = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .context("Nie udało się rozpoznać formatu audio")?;

    let track = format_reader
        .default_track(TrackType::Audio)
        .context("Brak ścieżki audio w pliku")?;

    let audio_params = track
        .codec_params
        .as_ref()
        .and_then(|cp| cp.audio())
        .context("Ścieżka nie zawiera parametrów audio")?;

    let sample_rate = audio_params
        .sample_rate
        .context("Brak informacji o sample rate")?;

    let channels = audio_params
        .channels
        .as_ref()
        .map(|ch| ch.count())
        .unwrap_or(1);

    let track_id = track.id;

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
        .context("Nie udało się utworzyć dekodera audio")?;

    let mut all_samples: Vec<f32> = Vec::new();

    // Dekoduj wszystkie pakiety
    loop {
        let packet = match format_reader.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(symphonia::core::errors::Error::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(_) => break,
        };

        if packet.track_id != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(_) => continue,
        };

        let n = decoded.samples_interleaved();
        if n == 0 {
            continue;
        }
        let mut buf = vec![0f32; n];
        decoded.copy_to_slice_interleaved::<f32, _>(buf.as_mut_slice());
        all_samples.extend_from_slice(&buf);
    }

    if all_samples.is_empty() {
        bail!("Nie udało się zdekodować żadnych sampli audio");
    }

    let mono = to_mono(&all_samples, channels);
    let resampled = if sample_rate != TARGET_SAMPLE_RATE {
        resample_linear(&mono, sample_rate, TARGET_SAMPLE_RATE)
    } else {
        mono
    };

    Ok(resampled)
}

/// Dekoduje surowe PCM 16-bit LE 16kHz mono
fn decode_raw_pcm16(data: &[u8]) -> Result<Vec<f32>> {
    if data.len() % 2 != 0 {
        bail!(
            "Dane PCM mają nieparzysty rozmiar ({} bajtów), oczekiwano wielokrotności 2",
            data.len()
        );
    }

    let samples: Vec<f32> = data
        .chunks_exact(2)
        .map(|chunk| {
            let sample = i16::from_le_bytes([chunk[0], chunk[1]]);
            sample as f32 / 32768.0
        })
        .collect();

    Ok(samples)
}

/// Konwertuje wielokanalowe audio do mono (srednia kanalow)
fn to_mono(samples: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return samples.to_vec();
    }

    samples
        .chunks_exact(channels)
        .map(|frame| {
            let sum: f32 = frame.iter().sum();
            sum / channels as f32
        })
        .collect()
}

/// Decodes an upload and writes it as a 16 kHz mono 16-bit PCM WAV file, for an
/// engine that reads WAV alone.
pub fn to_wav_16k_mono(data: &[u8]) -> Result<Vec<u8>> {
    let samples = decode_to_pcm_f32(data)?;
    let data_bytes = u32::try_from(samples.len() * 2)
        .ok()
        .filter(|bytes| *bytes <= u32::MAX - 36)
        .context("the audio is too long for one WAV file")?;
    let mut wav = Vec::with_capacity(44 + samples.len() * 2);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&TARGET_SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(TARGET_SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for sample in samples {
        let pcm = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }
    Ok(wav)
}

/// Resampling liniowa interpolacja z `from_rate` do `to_rate`
pub fn resample_linear(samples: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if from_rate == to_rate || samples.is_empty() {
        return samples.to_vec();
    }

    let ratio = from_rate as f64 / to_rate as f64;
    let output_len = (samples.len() as f64 / ratio).ceil() as usize;
    let mut output = Vec::with_capacity(output_len);

    for i in 0..output_len {
        let src_pos = i as f64 * ratio;
        let idx = src_pos as usize;
        let frac = src_pos - idx as f64;

        let sample = if idx + 1 < samples.len() {
            samples[idx] as f64 * (1.0 - frac) + samples[idx + 1] as f64 * frac
        } else {
            samples[samples.len() - 1] as f64
        };

        output.push(sample as f32);
    }

    output
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An upload in a container the decoder does not read is refused by name;
    /// taken for raw PCM it would come back as a transcript of noise.
    #[test]
    fn a_container_the_decoder_does_not_read_is_refused() {
        let flac = [b"fLaC".as_slice(), &[0u8; 64]].concat();
        let mp4 = [&[0u8, 0, 0, 0x20][..], b"ftypM4A ", &[0u8; 64]].concat();
        let webm = [&[0x1A, 0x45, 0xDF, 0xA3][..], &[0u8; 64]].concat();
        for (upload, name) in [(flac, "FLAC"), (mp4, "MP4/M4A"), (webm, "WebM/Matroska")] {
            let refusal = to_wav_16k_mono(&upload).expect_err(name).to_string();
            assert!(refusal.contains(name), "{refusal}");
        }
    }

    /// What a WAV-only engine is sent: a 44-byte header that says 16 kHz mono
    /// 16-bit PCM, then the upload's own samples.
    #[test]
    fn an_upload_becomes_a_16k_mono_wav() {
        let samples: [i16; 5] = [0, 16_384, -16_384, 1_000, -32_000];
        let upload: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();

        let wav = to_wav_16k_mono(&upload).unwrap();

        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()), 36 + 10);
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), 1, "PCM");
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1, "mono");
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(wav[28..32].try_into().unwrap()), 32_000);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16, "bits");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 10);
        let written: Vec<i16> = wav[44..]
            .chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(written.len(), samples.len());
        for (written, sample) in written.iter().zip(samples) {
            assert!((written - sample).abs() <= 1, "{written} against {sample}");
        }
        // The WAV it wrote is read back as the same audio.
        assert_eq!(decode_to_pcm_f32(&wav).unwrap().len(), samples.len());
    }

    #[test]
    fn test_to_mono_stereo() {
        let stereo = vec![1.0, 0.0, 0.5, 0.5, 0.0, 1.0];
        let mono = to_mono(&stereo, 2);
        assert_eq!(mono, vec![0.5, 0.5, 0.5]);
    }

    #[test]
    fn test_to_mono_passthrough() {
        let mono_in = vec![0.1, 0.2, 0.3];
        let mono_out = to_mono(&mono_in, 1);
        assert_eq!(mono_out, mono_in);
    }

    #[test]
    fn test_resample_linear_same_rate() {
        let samples = vec![1.0, 2.0, 3.0];
        let out = resample_linear(&samples, 16000, 16000);
        assert_eq!(out, samples);
    }

    #[test]
    fn test_resample_linear_downsample() {
        // 32kHz -> 16kHz: powinno zmniejszyc liczbe sampli o polowe
        let samples: Vec<f32> = (0..100).map(|i| i as f32).collect();
        let out = resample_linear(&samples, 32000, 16000);
        assert_eq!(out.len(), 50);
    }

    #[test]
    fn test_resample_linear_upsample() {
        // 8kHz -> 16kHz: powinno podwoic liczbe sampli
        let samples: Vec<f32> = (0..50).map(|i| i as f32).collect();
        let out = resample_linear(&samples, 8000, 16000);
        assert_eq!(out.len(), 100);
    }

    #[test]
    fn test_decode_raw_pcm16() {
        // Dwa sample: 0 i 32767 (max i16)
        let data: Vec<u8> = vec![0x00, 0x00, 0xFF, 0x7F];
        let out = decode_raw_pcm16(&data).unwrap();
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.0).abs() < f32::EPSILON);
        assert!((out[1] - (32767.0 / 32768.0)).abs() < 0.001);
    }

    #[test]
    fn test_detect_format_wav() {
        let mut data = vec![0u8; 12];
        data[0..4].copy_from_slice(b"RIFF");
        data[8..12].copy_from_slice(b"WAVE");
        assert!(matches!(detect_format(&data), AudioFormat::Wav));
    }

    #[test]
    fn test_detect_format_ogg() {
        let data = b"OggS\x00\x00\x00\x00";
        assert!(matches!(detect_format(data), AudioFormat::Ogg));
    }

    #[test]
    fn test_detect_format_mp3_id3() {
        let data = b"ID3\x04\x00\x00";
        assert!(matches!(detect_format(data), AudioFormat::Mp3));
    }

    #[test]
    fn test_detect_format_mp3_sync() {
        let data = vec![0xFF, 0xFB, 0x00, 0x00];
        assert!(matches!(detect_format(&data), AudioFormat::Mp3));
    }

    #[test]
    fn test_detect_format_raw_fallback() {
        let data = vec![0x00, 0x01, 0x02, 0x03];
        assert!(matches!(detect_format(&data), AudioFormat::RawPcm16));
    }

    #[test]
    fn test_decode_short_raw_pcm() {
        // 4 bajty = 2 sample PCM 16-bit
        let data = vec![0x00, 0x00, 0xFF, 0x7F];
        let result = decode_to_pcm_f32(&data).unwrap();
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn test_decode_too_short_error() {
        let data = vec![0x00];
        // 1 bajt - nieparzysty, ale fallback do raw PCM ktory wymaga parzystej dlugosci
        // Ale najpierw sprawdzi dlugosc < 4 - blad
        assert!(decode_to_pcm_f32(&data).is_err());
    }
}
