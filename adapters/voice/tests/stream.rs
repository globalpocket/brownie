use brownie_voice::{serve, Enhancer, Frame, HOP, INPUT_BYTES, OUTPUT_BYTES, SILENCE};
use std::io::{self, BufReader, ErrorKind};

struct Echo;
impl Enhancer for Echo {
    fn enhance(&mut self, mic: &Frame, _: &Frame) -> io::Result<Frame> {
        Ok(*mic)
    }
}

struct Gate;
impl Enhancer for Gate {
    fn enhance(&mut self, _: &Frame, _: &Frame) -> io::Result<Frame> {
        Ok(SILENCE)
    }
}

fn record(playing: bool, mic: i16, reference: i16) -> [u8; INPUT_BYTES] {
    let mut bytes = [0; INPUT_BYTES];
    bytes[0] = u8::from(playing);
    for pair in bytes[1..].chunks_exact_mut(4) {
        pair[..2].copy_from_slice(&mic.to_le_bytes());
        pair[2..].copy_from_slice(&reference.to_le_bytes());
    }
    bytes
}

fn run(frames: &[[u8; INPUT_BYTES]], backend: impl Enhancer) -> Vec<(bool, Frame)> {
    let mut out = vec![];
    serve(&*frames.concat(), &mut out, backend).unwrap();
    assert_eq!(out.len(), frames.len() * OUTPUT_BYTES);
    out.chunks_exact(OUTPUT_BYTES)
        .map(|record| {
            assert!(record[0] <= 1);
            let pcm =
                std::array::from_fn(|i| i16::from_le_bytes([record[1 + 2 * i], record[2 + 2 * i]]));
            (record[0] == 1, pcm)
        })
        .collect()
}

#[test]
fn soft_onset_uses_delayed_input_without_manufacturing_gate_evidence() {
    let first = record(false, 120, 0);
    let second = record(false, 240, 0);
    assert_eq!(run(&[first], Echo)[0], (true, [480; HOP]));
    let result = run(&[first, second, record(false, 0, 0)], Gate);
    assert_eq!(
        result,
        [(false, SILENCE), (false, [168; HOP]), (false, SILENCE)]
    );
}

#[test]
fn silent_browser_reference_and_nonzero_local_reference_both_protect_playback() {
    let weak = record(false, 120, 0);
    for playback in [record(true, -240, 0), record(false, -240, 1)] {
        let out = run(&[weak, playback, weak], Echo);
        assert_eq!(out[1], (true, [-240; HOP]));
        assert_eq!(out[2], (true, [480; HOP]));
    }
}

#[test]
fn full_scale_pcm_survives_and_gain_recovers_gradually() {
    let mut loud = record(false, i16::MAX, 0);
    loud[1..3].copy_from_slice(&i16::MIN.to_le_bytes());
    let mut frames = vec![loud];
    frames.extend([record(false, 200, 0); 30]);
    let out = run(&frames, Echo);
    assert_eq!(out[0].1[0], i16::MIN);
    assert_eq!(out[0].1[1], i16::MAX);
    assert_eq!(out[2].1, [200; HOP]);
    assert_eq!(out[30].1, [800; HOP]);
}

#[test]
fn no_previous_consonant_leaks_across_sessions() {
    let soft = record(false, 120, 0);
    assert_eq!(run(&[soft, soft], Gate)[1].1, [168; HOP]);
    assert_eq!(run(&[soft], Gate)[0].1, SILENCE);
}

#[test]
fn interleaved_pcm_keeps_both_channels_in_order() {
    struct Inspect;
    impl Enhancer for Inspect {
        fn enhance(&mut self, mic: &Frame, reference: &Frame) -> io::Result<Frame> {
            assert_eq!(mic[0], -1234);
            assert_eq!(mic[HOP - 1], 99);
            assert_eq!(reference[0], 5678);
            assert_eq!(reference[HOP - 1], -41);
            Ok(*reference)
        }
    }
    let mut frame = record(false, -1234, 5678);
    frame[INPUT_BYTES - 4..INPUT_BYTES - 2].copy_from_slice(&99_i16.to_le_bytes());
    frame[INPUT_BYTES - 2..].copy_from_slice(&(-41_i16).to_le_bytes());
    let result = run(&[frame], Inspect);
    assert_eq!(result[0].1[HOP - 1], -41);
}

#[test]
fn empty_input_is_clean_eof_and_invalid_flags_are_rejected() {
    let mut out = vec![];
    serve(io::empty(), &mut out, Echo).unwrap();
    for flag in [2, 255] {
        let e = serve(&[flag][..], &mut out, Echo).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidData);
    }
    assert!(out.is_empty());
}

#[test]
fn short_reads_do_not_change_record_boundaries() {
    let frames = [record(true, -12, 40), record(true, 99, 0)].concat();
    let mut out = vec![];
    let reader = BufReader::with_capacity(3, frames.as_slice());
    serve(reader, &mut out, Echo).unwrap();
    assert_eq!(out.len(), 2 * OUTPUT_BYTES);
    assert_eq!(out[1..3], (-12_i16).to_le_bytes());
    assert_eq!(
        out[OUTPUT_BYTES + 1..OUTPUT_BYTES + 3],
        99_i16.to_le_bytes()
    );
}

#[test]
fn truncated_second_record_never_produces_a_partial_reply() {
    let frame = record(false, 50, 0);
    for len in [1, 2, INPUT_BYTES - 1] {
        let input = [&frame[..], &frame[..len]].concat();
        let mut out = vec![];
        let err = serve(input.as_slice(), &mut out, Echo).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
        assert_eq!(out.len(), OUTPUT_BYTES);
    }
}

#[test]
fn enhancer_failure_does_not_pass_through_raw_audio() {
    struct Broken;
    impl Enhancer for Broken {
        fn enhance(&mut self, _: &Frame, _: &Frame) -> io::Result<Frame> {
            Err(io::Error::other("test failure"))
        }
    }
    let mut out = vec![];
    assert!(serve(&record(false, 200, 0)[..], &mut out, Broken).is_err());
    assert!(out.is_empty());
}
