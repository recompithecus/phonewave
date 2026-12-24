//! The part of Vosk's C API (`vosk_api.h`, 0.3.45) speechd uses, opened at
//! run time with dlopen. Vosk's API is plain C with no structs passed by
//! value, so no shim is needed.

use std::ffi::{CStr, CString, c_char, c_float, c_int, c_void};
use std::path::Path;
use std::sync::Arc;

use libloading::Library;

type SetLogFn = unsafe extern "C" fn(c_int);
type ModelNewFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type FreeFn = unsafe extern "C" fn(*mut c_void);
type RecNewFn = unsafe extern "C" fn(*mut c_void, c_float) -> *mut c_void;
type AcceptFn = unsafe extern "C" fn(*mut c_void, *const c_float, c_int) -> c_int;
type ResultFn = unsafe extern "C" fn(*mut c_void) -> *const c_char;

pub struct Api {
    model_new: ModelNewFn,
    model_free: FreeFn,
    rec_new: RecNewFn,
    rec_free: FreeFn,
    accept: AcceptFn,
    partial: ResultFn,
    result: ResultFn,
    final_result: ResultFn,
    _lib: Library,
}

macro_rules! sym {
    ($lib:expr, $name:literal) => {
        // SAFETY: the annotated type at each use matches vosk_api.h.
        *unsafe { $lib.get(concat!($name, "\0").as_bytes()) }
            .map_err(|e| format!("{}: {e}", $name))?
    };
}

impl Api {
    pub fn open(path: &Path) -> Result<Self, String> {
        // SAFETY: libvosk runs no initialisers with side effects on load.
        let lib = unsafe { Library::new(path) }.map_err(|e| format!("{}: {e}", path.display()))?;
        let set_log: SetLogFn = sym!(lib, "vosk_set_log_level");
        // SAFETY: plain int; -1 silences Kaldi's logging.
        unsafe { set_log(-1) };
        Ok(Self {
            model_new: sym!(lib, "vosk_model_new"),
            model_free: sym!(lib, "vosk_model_free"),
            rec_new: sym!(lib, "vosk_recognizer_new"),
            rec_free: sym!(lib, "vosk_recognizer_free"),
            accept: sym!(lib, "vosk_recognizer_accept_waveform_f"),
            partial: sym!(lib, "vosk_recognizer_partial_result"),
            result: sym!(lib, "vosk_recognizer_result"),
            final_result: sym!(lib, "vosk_recognizer_final_result"),
            _lib: lib,
        })
    }
}

/// A loaded model folder. Freed on drop.
pub struct Model {
    api: Arc<Api>,
    ptr: *mut c_void,
}

// SAFETY: a Vosk model is read-only after loading and documented as
// shareable between recognizers on other threads.
unsafe impl Send for Model {}
unsafe impl Sync for Model {}

impl Model {
    pub fn load(api: Arc<Api>, dir: &Path) -> Result<Self, String> {
        let path = CString::new(dir.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: a valid path string.
        let ptr = unsafe { (api.model_new)(path.as_ptr()) };
        if ptr.is_null() {
            return Err(format!("vosk could not load {}", dir.display()));
        }
        Ok(Self { api, ptr })
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        // SAFETY: freed once, after every recognizer that used it.
        unsafe { (self.api.model_free)(self.ptr) };
    }
}

/// One utterance stream. Holds its model alive.
pub struct Recognizer {
    model: Arc<Model>,
    ptr: *mut c_void,
}

// SAFETY: used from the session thread only.
unsafe impl Send for Recognizer {}

fn text(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: Vosk returns a NUL-terminated JSON string it owns until the
    // next call on the recognizer; copied at once.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

impl Recognizer {
    pub fn new(model: Arc<Model>, rate: f32) -> Result<Self, String> {
        // SAFETY: a live model.
        let ptr = unsafe { (model.api.rec_new)(model.ptr, rate) };
        if ptr.is_null() {
            return Err("vosk could not make a recognizer".into());
        }
        Ok(Self { model, ptr })
    }

    /// Samples in Vosk's float scale (16-bit range). True at an endpoint:
    /// `result` then holds the finished phrase.
    pub fn accept(&mut self, samples: &[f32]) -> bool {
        // SAFETY: the slice lives for the call.
        unsafe { (self.model.api.accept)(self.ptr, samples.as_ptr(), samples.len() as c_int) == 1 }
    }

    pub fn partial(&mut self) -> String {
        // SAFETY: a live recognizer.
        text(unsafe { (self.model.api.partial)(self.ptr) })
    }

    pub fn result(&mut self) -> String {
        // SAFETY: a live recognizer.
        text(unsafe { (self.model.api.result)(self.ptr) })
    }

    pub fn final_result(&mut self) -> String {
        // SAFETY: a live recognizer.
        text(unsafe { (self.model.api.final_result)(self.ptr) })
    }
}

impl Drop for Recognizer {
    fn drop(&mut self) {
        // SAFETY: freed once.
        unsafe { (self.model.api.rec_free)(self.ptr) };
    }
}
