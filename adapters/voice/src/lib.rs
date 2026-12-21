//! Per-connection BROWNIE Voice input processor. No device, network, or file access.

use std::io::{self, ErrorKind, Read, Write};

pub const SAMPLE_RATE: usize = 16_000;
pub const HOP: usize = 256;
pub type Frame = [i16; HOP];
pub const SILENCE: Frame = [0; HOP];
pub const INPUT_BYTES: usize = 1 + 4 * HOP;
pub const OUTPUT_BYTES: usize = 1 + 2 * HOP;

/// One enhancer per session. The reference is the far-end audio, or silence.
pub trait Enhancer {
    fn enhance(&mut self, mic: &Frame, reference: &Frame) -> io::Result<Frame>;
}

pub struct Output {
    pub samples: Frame,
    /// True only if the enhanced signal passed the native gate, before mixing.
    pub above_gate: bool,
}

struct Listening<E> {
    enhancer: E,
    peak: f64,
    previous: Option<Frame>,
}

impl<E: Enhancer> Listening<E> {
    fn new(enhancer: E) -> Self {
        Self {
            enhancer,
            peak: 1.0,
            previous: None,
        }
    }

    fn process(&mut self, mut mic: Frame, reference: &Frame, playing: bool) -> io::Result<Output> {
        // A browser doing its own echo cancellation can send an empty reference
        // during playback. Neither path may boost or reintroduce the speaker.
        let playback = playing || reference != &SILENCE;
        if playback {
            self.previous = None;
            self.peak = 1.0;
        } else {
            let peak = mic.iter().map(|x| x.unsigned_abs()).max().unwrap_or(0);
            self.peak = (self.peak * 0.9).max(f64::from(peak)).max(1.0);
            let gain = (10_500.0 / self.peak).clamp(1.0, 4.0);
            for x in &mut mic {
                *x = (f64::from(*x) * gain).round_ties_even() as i16;
            }
        }

        let mut samples = self.enhancer.enhance(&mic, reference)?;
        let above_gate = samples != SILENCE;
        if !playback {
            // Overlap-add emits audio one hop behind the current microphone.
            if let Some(previous) = self.previous.replace(mic) {
                if mic != SILENCE {
                    for (sample, prior) in samples.iter_mut().zip(previous) {
                        *sample = (0.65 * f64::from(*sample) + 0.35 * f64::from(prior))
                            .round_ties_even() as i16;
                    }
                }
            }
        }
        Ok(Output {
            samples,
            above_gate,
        })
    }
}

/// Serve one session. A truncated frame, invalid flag or backend error ends it.
/// Each complete response is flushed immediately to allow lock-step pipe I/O.
pub fn serve(
    mut input: impl Read,
    mut output: impl Write,
    enhancer: impl Enhancer,
) -> io::Result<()> {
    let mut session = Listening::new(enhancer);
    let mut record = [0; INPUT_BYTES];
    let mut reply = [0; OUTPUT_BYTES];
    loop {
        match input.read(&mut record[..1]) {
            Ok(0) => return Ok(()),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
            Ok(_) => {}
        }
        let playing = match record[0] {
            0 => false,
            1 => true,
            _ => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "invalid playback flag",
                ))
            }
        };
        input.read_exact(&mut record[1..])?;
        let (mut mic, mut reference) = (SILENCE, SILENCE);
        for (i, pair) in record[1..].chunks_exact(4).enumerate() {
            mic[i] = i16::from_le_bytes([pair[0], pair[1]]);
            reference[i] = i16::from_le_bytes([pair[2], pair[3]]);
        }
        let frame = session.process(mic, &reference, playing)?;
        reply[0] = u8::from(frame.above_gate);
        for (dst, sample) in reply[1..].chunks_exact_mut(2).zip(frame.samples) {
            dst.copy_from_slice(&sample.to_le_bytes());
        }
        output.write_all(&reply)?;
        output.flush()?;
    }
}
