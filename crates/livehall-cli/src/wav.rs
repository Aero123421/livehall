//! WAV input/output via `hound`.

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};

/// Read any PCM/float WAV as stereo f32 (mono is duplicated, only the first
/// two of more channels are used). Returns `(left, right, sample_rate,
/// channels in the file)`.
pub fn read_stereo(path: &str) -> Result<(Vec<f32>, Vec<f32>, f64, usize), String> {
    let (mut ch, fs) = read_channels(path)?;
    let channels = ch.len();
    let left = ch.remove(0);
    let right = if ch.is_empty() {
        left.clone()
    } else {
        ch.remove(0)
    };
    Ok((left, right, fs, channels))
}

/// Read any PCM/float WAV: one vector per channel and the sample rate.
pub fn read_channels(path: &str) -> Result<(Vec<Vec<f32>>, f64), String> {
    // A WAV written to a pipe has no length in its header (the writer could
    // not go back to fill it in); the reader used here does not accept that.
    let mut r = WavReader::open(path).map_err(|e| match e {
        hound::Error::FormatError(_) => format!(
            "{path}: {e} (if the file was written to a pipe, its header has no length: write it to a file instead)"
        ),
        _ => format!("{path}: {e}"),
    })?;
    let spec = r.spec();
    let ch = spec.channels as usize;
    if ch == 0 {
        return Err(format!("{path}: no channels"));
    }
    // Straight into one vector per channel: a long file is held in memory
    // once, not twice. (The reservation is capped, so a header that claims
    // an absurd length cannot ask for all the memory there is.)
    let declared = r.duration() as usize;
    let frames = declared.min(1 << 24);
    let mut channels: Vec<Vec<f32>> = (0..ch).map(|_| Vec::with_capacity(frames)).collect();
    let mut push = |i: usize, v: f32| channels[i % ch].push(v);
    // A file that ends before its header says so (a recording or a download
    // that was cut off): what is there is used, and said.
    let mut cut_off = false;
    match spec.sample_format {
        SampleFormat::Float => {
            for (i, s) in r.samples::<f32>().enumerate() {
                match s {
                    Ok(v) => push(i, v),
                    Err(e) if ended_early(&e) => {
                        cut_off = true;
                        break;
                    }
                    Err(e) => return Err(format!("{path}: {e}")),
                }
            }
        }
        SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            for (i, s) in r.samples::<i32>().enumerate() {
                match s {
                    Ok(v) => push(i, v as f32 * scale),
                    Err(e) if ended_early(&e) => {
                        cut_off = true;
                        break;
                    }
                    Err(e) => return Err(format!("{path}: {e}")),
                }
            }
        }
    }
    // Whole frames only.
    let whole = channels.iter().map(|c| c.len()).min().unwrap_or(0);
    channels.iter_mut().for_each(|c| c.truncate(whole));
    if cut_off {
        if whole == 0 {
            return Err(format!("{path}: the file ends before its first sample"));
        }
        eprintln!(
            "  note: {path} ends before its header says ({whole} of {declared} frames): using what is there"
        );
    }
    Ok((channels, spec.sample_rate as f64))
}

/// The data ran out before the length given in the header.
fn ended_early(e: &hound::Error) -> bool {
    match e {
        hound::Error::IoError(io) => {
            io.kind() == std::io::ErrorKind::UnexpectedEof
                || io.to_string().contains("enough bytes")
        }
        _ => false,
    }
}

/// Write interleaved channels. `bits`: 16, 24 (TPDF-dithered PCM) or 32 (float).
pub fn write(path: &str, channels: &[&[f32]], fs: f64, bits: u16) -> Result<(), String> {
    let float = bits == 32;
    let spec = WavSpec {
        channels: channels.len() as u16,
        sample_rate: fs.round() as u32,
        bits_per_sample: bits,
        sample_format: if float {
            SampleFormat::Float
        } else {
            SampleFormat::Int
        },
    };
    let mut w = WavWriter::create(path, spec).map_err(|e| format!("{path}: {e}"))?;
    let n = channels.iter().map(|c| c.len()).max().unwrap_or(0);
    let mut seed: u32 = 0x1234_5678;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32
    };
    let full = ((1i64 << (bits.min(31) - 1)) - 1) as f32;
    for i in 0..n {
        for c in channels {
            let v = c.get(i).copied().unwrap_or(0.0);
            if float {
                w.write_sample(v).map_err(|e| e.to_string())?;
            } else {
                let d = rnd() - rnd(); // TPDF, ±1 LSB
                let q = (v.clamp(-1.0, 1.0) * full + d)
                    .round()
                    .clamp(-full - 1.0, full) as i32;
                w.write_sample(q).map_err(|e| e.to_string())?;
            }
        }
    }
    w.finalize().map_err(|e| e.to_string())
}
