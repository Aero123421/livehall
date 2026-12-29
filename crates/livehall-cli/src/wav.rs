//! WAV input/output via `hound`.

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};

use livehall::{InputLayout, OutputLayout};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

// Hound discards dwChannelMask on read and derives it from the count on
// write. Locate it by walking RIFF chunks (including odd-size padding).
fn mask_field(f: &mut File) -> io::Result<Option<u64>> {
    let mut header = [0; 12];
    f.read_exact(&mut header)?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
        return Ok(None);
    }
    loop {
        let mut chunk = [0; 8];
        f.read_exact(&mut chunk)?;
        let size = u32::from_le_bytes(chunk[4..].try_into().unwrap()) as i64;
        if &chunk[..4] == b"fmt " {
            let mut tag = [0; 2];
            f.read_exact(&mut tag)?;
            return Ok(if tag == [0xfe, 0xff] && size >= 40 {
                Some(f.stream_position()? + 18)
            } else {
                None
            });
        }
        if &chunk[..4] == b"data" {
            return Ok(None);
        }
        f.seek(SeekFrom::Current(size + (size & 1)))?;
    }
}

fn open(path: &str) -> io::Result<(File, u32)> {
    let mut file = File::open(path)?;
    let mut mask = [0; 4];
    if let Some(offset) = mask_field(&mut file)? {
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(&mut mask)?;
    }
    file.rewind()?;
    Ok((file, u32::from_le_bytes(mask)))
}

fn check_input(path: &str, channels: usize, mask: u32, layout: InputLayout) -> Result<(), String> {
    if layout == InputLayout::StereoSub {
        if channels != 3 {
            return Err(format!(
                "{path}: --in stereo+sub needs three channels (left, right, sub), found {channels}"
            ));
        }
        if mask != 0 && mask != 0xb {
            eprintln!("  warning: {path} has channel mask {mask:#x}. Explicit --in stereo+sub treats channel 3 as the sub send.");
        }
        return Ok(());
    }
    match (channels, mask) {
        (1, 0 | 1 | 4) | (2, 0 | 3) => Ok(()),
        _ => Err(format!("{path}: unsupported or ambiguous WAV ({channels} channels, mask {mask:#x}). Convert to mono or stereo first. For a dedicated L/R/sub send use render --in stereo+sub with exactly three channels.")),
    }
}

/// Reject ambiguous inputs before decoding the sample data.
pub fn read_channels(path: &str, layout: InputLayout) -> Result<(Vec<Vec<f32>>, f64), String> {
    let (file, mask) = open(path).map_err(|e| format!("{path}: {e}"))?;
    // A WAV written to a pipe has no length in its header (the writer could
    // not go back to fill it in); the reader used here does not accept that.
    let mut r = WavReader::new(BufReader::new(file)).map_err(|e| match e {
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
    check_input(path, ch, mask, layout)?;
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

#[derive(Clone, Copy)]
pub enum Content {
    Audio(OutputLayout),
    Ir(InputLayout, OutputLayout),
}

impl Content {
    fn labels(self) -> Vec<String> {
        match self {
            Self::Audio(out) => out.labels().iter().map(|s| s.to_string()).collect(),
            Self::Ir(input, out) => input
                .labels()
                .iter()
                .flat_map(|i| out.labels().iter().map(move |o| format!("{i}-to-{o}")))
                .collect(),
        }
    }
}

// A route matrix and ACN components have no speaker positions. Also
// embed their order as a standard RIFF INFO comment. Readers which guess
// a speaker layout for unassigned channels should use the split files.
fn describe(f: &mut File, content: Content, labels: &[String]) -> io::Result<()> {
    f.rewind()?;
    let offset = mask_field(f)?.ok_or_else(|| io::Error::other("expected WAVEFORMATEXTENSIBLE"))?;
    f.seek(SeekFrom::Start(offset))?;
    f.write_all(&0u32.to_le_bytes())?;
    let kind = match content {
        Content::Audio(_) => "AmbiX ACN/SN3D",
        Content::Ir(_, OutputLayout::Ambisonics) => "IR matrix AmbiX ACN/SN3D",
        Content::Ir(..) => "IR matrix",
    };
    let mut text = format!("livehall {kind} [{}]\0", labels.join(", ")).into_bytes();
    let n = text.len() as u32;
    if n % 2 != 0 {
        text.push(0);
    }
    let end = f.seek(SeekFrom::End(0))?;
    if end % 2 != 0 {
        f.write_all(&[0])?;
    }
    f.write_all(b"LIST")?;
    f.write_all(&(12 + text.len() as u32).to_le_bytes())?;
    f.write_all(b"INFOICMT")?;
    f.write_all(&n.to_le_bytes())?;
    f.write_all(&text)?;
    let size =
        u32::try_from(f.stream_position()? - 8).map_err(|_| io::Error::other("WAV too large"))?;
    f.seek(SeekFrom::Start(4))?;
    f.write_all(&size.to_le_bytes())
}

pub fn write(
    path: &str,
    channels: &[&[f32]],
    fs: f64,
    bits: u16,
    content: Content,
    split: bool,
) -> Result<(), String> {
    let labels = content.labels();
    if labels.len() != channels.len() {
        return Err("channel layout mismatch".into());
    }
    let path = Path::new(path);
    if split {
        let stem = path.file_stem().ok_or("expected a filename for --split")?;
        for (label, &c) in labels.iter().zip(channels) {
            let mut name = stem.to_os_string();
            name.push(format!("-{label}.wav"));
            write_file(&path.with_file_name(name), &[c], fs, bits, None)?;
        }
        return Ok(());
    }
    let metadata = match content {
        Content::Audio(OutputLayout::Ambisonics) | Content::Ir(..) => Some((content, labels)),
        _ => None,
    };
    write_file(path, channels, fs, bits, metadata)
}

/// Write interleaved channels. `bits`: 16, 24 (TPDF-dithered PCM) or 32 (float).
fn write_file(
    path: &Path,
    channels: &[&[f32]],
    fs: f64,
    bits: u16,
    metadata: Option<(Content, Vec<String>)>,
) -> Result<(), String> {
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
    let mut file = File::options()
        .create(true)
        .truncate(true)
        .read(metadata.is_some())
        .write(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut w = WavWriter::new(BufWriter::new(&mut file), spec).map_err(|e| e.to_string())?;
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
    w.finalize().map_err(|e| e.to_string())?;
    if let Some((content, labels)) = metadata {
        describe(&mut file, content, &labels).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}
