//! One private stdin/stdout pipe pair per session. No microphone access.
use brownie_voice::{serve, Enhancer, Frame, HOP, SAMPLE_RATE, SILENCE};
use std::{
    env,
    ffi::{c_char, c_float, c_int, CString},
    fs::File,
    io,
    num::NonZeroUsize,
    os::fd::{AsFd, AsRawFd},
    os::unix::fs::FileTypeExt,
    path::Path,
    process::ExitCode,
};

unsafe extern "C" {
    fn dup2(from: c_int, to: c_int) -> c_int;
}

/// The linked model loader writes text to stdout, even on clean shutdown.
/// Reserve a private copy for PCM before calling any native code. The native
/// backend can also print model paths on stderr, so suppress its diagnostics.
fn reserve_pipe() -> io::Result<File> {
    let input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let pipe = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    if !input.metadata()?.file_type().is_fifo() || !pipe.metadata()?.file_type().is_fifo() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let sink = File::create("/dev/null")?;
    for fd in [io::stdout().as_raw_fd(), io::stderr().as_raw_fd()] {
        // SAFETY: startup is single-threaded and sink lives through both calls.
        if unsafe { dup2(sink.as_raw_fd(), fd) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(pipe)
}

// LocalVQE's C API uses uintptr_t for the context, and copies all samples
// synchronously. Never expose the handle or arbitrary lengths to callers.
#[link(name = "localvqe")]
unsafe extern "C" {
    fn localvqe_new(path: *const c_char) -> usize;
    fn localvqe_free(ctx: usize);
    fn localvqe_sample_rate(ctx: usize) -> c_int;
    fn localvqe_hop_length(ctx: usize) -> c_int;
    fn localvqe_set_noise_gate(ctx: usize, enabled: c_int, dbfs: c_float) -> c_int;
    fn localvqe_reset(ctx: usize);
    fn localvqe_process_frame_s16(
        ctx: usize,
        mic: *const i16,
        reference: *const i16,
        samples: c_int,
        output: *mut i16,
    ) -> c_int;
}

struct Native(NonZeroUsize);

impl Native {
    fn open(model: &Path) -> io::Result<Self> {
        if !model.is_absolute() || !model.is_file() {
            return Err(io::Error::other("expected absolute path to a local model"));
        }
        let path = CString::new(model.as_os_str().as_encoded_bytes())?;
        // SAFETY: path is NUL-terminated and valid for the duration of new().
        let raw = unsafe { localvqe_new(path.as_ptr()) };
        let mut ctx =
            Self(NonZeroUsize::new(raw).ok_or_else(|| io::Error::other("model load failed"))?);
        // SAFETY: ctx exclusively owns a live handle. Check the geometry before
        // passing any sample buffers to the C implementation.
        unsafe {
            if localvqe_sample_rate(raw) != SAMPLE_RATE as c_int
                || localvqe_hop_length(raw) != HOP as c_int
                || localvqe_set_noise_gate(raw, 1, -50.0) != 0
            {
                return Err(io::Error::other("incompatible audio configuration"));
            }
            localvqe_reset(raw);
        }
        ctx.enhance(&SILENCE, &SILENCE)?;
        Ok(ctx)
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        // SAFETY: the single owner releases the context exactly once.
        unsafe { localvqe_free(self.0.get()) }
    }
}

impl Enhancer for Native {
    fn enhance(&mut self, mic: &Frame, reference: &Frame) -> io::Result<Frame> {
        let mut out = SILENCE;
        // SAFETY: all three buffers contain HOP samples, out is exclusive
        // and the native wrapper never retains buffer pointers.
        let status = unsafe {
            localvqe_process_frame_s16(
                self.0.get(),
                mic.as_ptr(),
                reference.as_ptr(),
                HOP as c_int,
                out.as_mut_ptr(),
            )
        };
        if status != 0 {
            return Err(io::Error::other("enhancement failed"));
        }
        Ok(out)
    }
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let (Some(model), None) = (args.next(), args.next()) else {
        eprintln!("usage: brownie-voice-vqe ABSOLUTE_MODEL_PATH");
        return ExitCode::FAILURE;
    };
    let Ok(diagnostics) = io::stderr().as_fd().try_clone_to_owned() else {
        return ExitCode::FAILURE;
    };
    let result = reserve_pipe().and_then(|pipe| {
        let native = Native::open(Path::new(&model))?;
        serve(io::stdin().lock(), pipe, native)
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            use io::Write;
            let _ = writeln!(
                File::from(diagnostics),
                "BROWNIE Voice stopped ({:?})",
                error.kind()
            );
            ExitCode::FAILURE
        }
    }
}
