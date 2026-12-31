//! The part of Moonshine's C API (`moonshine-c-api.h`, header version
//! 30000) that speechd uses, opened at run time with `dlopen`, so speechd
//! builds and runs without the library and reports "no-model" instead.

use std::ffi::{CStr, CString, c_char};
use std::path::Path;

use libloading::Library;

pub const HEADER_VERSION: i32 = 30000;
pub const ARCH_SMALL_STREAMING: u32 = 4;
pub const ARCH_MEDIUM_STREAMING: u32 = 5;
pub const FLAG_FORCE_UPDATE: u32 = 1;

#[repr(C)]
pub struct MoonshineOption {
    pub name: *const c_char,
    pub value: *const c_char,
}

/// `struct transcript_line_t`; field order and types match the header.
#[repr(C)]
pub struct TranscriptLine {
    pub text: *const c_char,
    pub audio_data: *const f32,
    pub audio_data_count: usize,
    pub start_time: f32,
    pub duration: f32,
    pub id: u64,
    pub is_complete: i8,
    pub is_updated: i8,
    pub is_new: i8,
    pub has_text_changed: i8,
    pub have_speakers_changed: i8,
    pub speaker_spans: *const std::ffi::c_void,
    pub speaker_span_count: u64,
    pub last_transcription_latency_ms: u32,
    pub words: *const std::ffi::c_void,
    pub word_count: u64,
}

#[repr(C)]
pub struct Transcript {
    pub lines: *mut TranscriptLine,
    pub line_count: u64,
}

/// One line copied out of the library's memory.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    pub start_time: f32,
    pub duration: f32,
    pub complete: bool,
    pub text_changed: bool,
    pub latency_ms: u32,
}

type LoadFn = unsafe extern "C" fn(*const c_char, u32, *const MoonshineOption, u64, i32) -> i32;
type FreeTranscriberFn = unsafe extern "C" fn(i32);
type HandleFn = unsafe extern "C" fn(i32, i32) -> i32;
type CreateStreamFn = unsafe extern "C" fn(i32, u32) -> i32;
type AddAudioFn = unsafe extern "C" fn(i32, i32, *const f32, u64, i32, u32) -> i32;
type TranscribeFn = unsafe extern "C" fn(i32, i32, u32, *mut *mut Transcript) -> i32;
type ErrorStringFn = unsafe extern "C" fn(i32) -> *const c_char;

/// The opened library and its function pointers.
pub struct Api {
    load: LoadFn,
    free_transcriber: FreeTranscriberFn,
    create_stream: CreateStreamFn,
    free_stream: HandleFn,
    start_stream: HandleFn,
    stop_stream: HandleFn,
    add_audio: AddAudioFn,
    transcribe: TranscribeFn,
    error_string: ErrorStringFn,
    _lib: Library,
}

macro_rules! sym {
    ($lib:expr, $name:literal) => {
        // SAFETY: the type annotation at each use matches the C prototype.
        *unsafe { $lib.get(concat!($name, "\0").as_bytes()) }
            .map_err(|e| format!("{}: {e}", $name))?
    };
}

impl Api {
    pub fn open(path: &Path) -> Result<Self, String> {
        // SAFETY: libmoonshine runs no unsound initialisers on load.
        let lib = unsafe { Library::new(path) }.map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self {
            load: sym!(lib, "moonshine_load_transcriber_from_files"),
            free_transcriber: sym!(lib, "moonshine_free_transcriber"),
            create_stream: sym!(lib, "moonshine_create_stream"),
            free_stream: sym!(lib, "moonshine_free_stream"),
            start_stream: sym!(lib, "moonshine_start_stream"),
            stop_stream: sym!(lib, "moonshine_stop_stream"),
            add_audio: sym!(lib, "moonshine_transcribe_add_audio_to_stream"),
            transcribe: sym!(lib, "moonshine_transcribe_stream"),
            error_string: sym!(lib, "moonshine_error_to_string"),
            _lib: lib,
        })
    }

    fn describe(&self, code: i32) -> String {
        // SAFETY: the library returns a static NUL-terminated string.
        let text = unsafe { (self.error_string)(code) };
        if text.is_null() {
            return format!("moonshine error {code}");
        }
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }

    fn check(&self, what: &str, code: i32) -> Result<i32, String> {
        if code < 0 {
            Err(format!("{what}: {}", self.describe(code)))
        } else {
            Ok(code)
        }
    }

    pub fn load_transcriber(&self, dir: &Path, arch: u32) -> Result<i32, String> {
        let dir = CString::new(dir.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: a valid path string and no options.
        let handle =
            unsafe { (self.load)(dir.as_ptr(), arch, std::ptr::null(), 0, HEADER_VERSION) };
        self.check("load transcriber", handle)
    }

    pub fn free_transcriber(&self, transcriber: i32) {
        // SAFETY: the handle came from load_transcriber and is freed once.
        unsafe { (self.free_transcriber)(transcriber) }
    }

    pub fn create_stream(&self, transcriber: i32) -> Result<i32, String> {
        // SAFETY: plain handles.
        self.check("create stream", unsafe {
            (self.create_stream)(transcriber, 0)
        })
    }

    pub fn free_stream(&self, transcriber: i32, stream: i32) {
        // SAFETY: plain handles.
        unsafe { (self.free_stream)(transcriber, stream) };
    }

    pub fn start_stream(&self, transcriber: i32, stream: i32) -> Result<(), String> {
        // SAFETY: plain handles.
        self.check("start stream", unsafe {
            (self.start_stream)(transcriber, stream)
        })
        .map(drop)
    }

    pub fn stop_stream(&self, transcriber: i32, stream: i32) -> Result<(), String> {
        // SAFETY: plain handles.
        self.check("stop stream", unsafe {
            (self.stop_stream)(transcriber, stream)
        })
        .map(drop)
    }

    pub fn add_audio(&self, transcriber: i32, stream: i32, samples: &[f32]) -> Result<(), String> {
        let rate = crate::engine::SAMPLE_RATE as i32;
        // SAFETY: the pointer and length describe one live slice.
        let code = unsafe {
            (self.add_audio)(
                transcriber,
                stream,
                samples.as_ptr(),
                samples.len() as u64,
                rate,
                0,
            )
        };
        self.check("add audio", code).map(drop)
    }

    /// Runs the model and copies every line out of the library's memory.
    pub fn transcribe(
        &self,
        transcriber: i32,
        stream: i32,
        flags: u32,
    ) -> Result<Vec<Line>, String> {
        let mut out: *mut Transcript = std::ptr::null_mut();
        // SAFETY: `out` receives a pointer the library owns until its next call.
        let code = unsafe { (self.transcribe)(transcriber, stream, flags, &mut out) };
        self.check("transcribe", code)?;
        if out.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: the library promises `line_count` valid lines.
        let transcript = unsafe { &*out };
        if transcript.lines.is_null() {
            return Ok(Vec::new());
        }
        let lines =
            unsafe { std::slice::from_raw_parts(transcript.lines, transcript.line_count as usize) };
        Ok(lines.iter().map(copy_line).collect())
    }
}

fn copy_line(line: &TranscriptLine) -> Line {
    let text = if line.text.is_null() {
        String::new()
    } else {
        // SAFETY: a NUL-terminated UTF-8 string owned by the library.
        unsafe { CStr::from_ptr(line.text) }
            .to_string_lossy()
            .into_owned()
    };
    Line {
        text,
        start_time: line.start_time,
        duration: line.duration,
        complete: line.is_complete != 0,
        text_changed: line.has_text_changed != 0,
        latency_ms: line.last_transcription_latency_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_layout_matches_the_header() {
        // Checked against gcc on the real header (aarch64 and x86_64 LP64):
        // sizeof 88, offsets 40, 48, 64, 72.
        assert_eq!(std::mem::size_of::<TranscriptLine>(), 88);
        assert_eq!(std::mem::offset_of!(TranscriptLine, is_complete), 40);
        assert_eq!(std::mem::offset_of!(TranscriptLine, speaker_spans), 48);
        assert_eq!(
            std::mem::offset_of!(TranscriptLine, last_transcription_latency_ms),
            64
        );
        assert_eq!(std::mem::offset_of!(TranscriptLine, words), 72);
    }

    #[test]
    fn a_missing_library_is_an_error() {
        assert!(Api::open(Path::new("/nonexistent/libmoonshine.so")).is_err());
    }
}
