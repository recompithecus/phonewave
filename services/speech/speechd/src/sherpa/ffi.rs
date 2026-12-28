//! speechd's sherpa-onnx shim (`shim/sherpa-shim.c`, ABI 1), opened at
//! run time with dlopen.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::sync::Arc;

use libloading::Library;

const ABI: c_int = 1;

type AbiFn = unsafe extern "C" fn() -> c_int;
type NewFn = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    c_int,
) -> *mut c_void;
type FreeFn = unsafe extern "C" fn(*mut c_void);
type DecodeFn = unsafe extern "C" fn(*mut c_void, *const f32, c_int) -> *mut c_char;
type StreamNewFn = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type FeedFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *const f32, c_int) -> c_int;
type TextFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_char;
type PairFn = unsafe extern "C" fn(*mut c_void, *mut c_void);
type FreeTextFn = unsafe extern "C" fn(*mut c_char);

pub struct Shim {
    offline_new: NewFn,
    offline_free: FreeFn,
    offline_decode: DecodeFn,
    online_new: NewFn,
    online_free: FreeFn,
    stream_new: StreamNewFn,
    stream_free: FreeFn,
    feed: FeedFn,
    text: TextFn,
    reset: PairFn,
    finish: PairFn,
    free_text: FreeTextFn,
    _lib: Library,
}

macro_rules! sym {
    ($lib:expr, $name:literal) => {
        // SAFETY: the annotated type at each use matches the shim's prototype.
        *unsafe { $lib.get(concat!($name, "\0").as_bytes()) }
            .map_err(|e| format!("{}: {e}", $name))?
    };
}

/// Paths of a transducer model, all inside one folder.
pub struct Files {
    pub encoder: CString,
    pub decoder: CString,
    pub joiner: CString,
    pub tokens: CString,
    pub model_type: CString,
}

impl Files {
    pub fn new(dir: &Path, names: [&str; 4], model_type: &str) -> Result<Self, String> {
        let c = |name: &str| {
            let p = dir.join(name);
            if !p.is_file() {
                return Err(format!("{} is missing", p.display()));
            }
            CString::new(p.to_string_lossy().as_bytes()).map_err(|e| e.to_string())
        };
        Ok(Self {
            encoder: c(names[0])?,
            decoder: c(names[1])?,
            joiner: c(names[2])?,
            tokens: c(names[3])?,
            model_type: CString::new(model_type).map_err(|e| e.to_string())?,
        })
    }
}

impl Shim {
    pub fn open(path: &Path) -> Result<Self, String> {
        // SAFETY: the shim runs no initialisers with side effects.
        let lib = unsafe { Library::new(path) }.map_err(|e| format!("{}: {e}", path.display()))?;
        let abi: AbiFn = sym!(lib, "ss_abi");
        // SAFETY: no arguments.
        let found = unsafe { abi() };
        if found != ABI {
            return Err(format!(
                "{}: shim ABI {found}, speechd needs {ABI}",
                path.display()
            ));
        }
        Ok(Self {
            offline_new: sym!(lib, "ss_offline_new"),
            offline_free: sym!(lib, "ss_offline_free"),
            offline_decode: sym!(lib, "ss_offline_decode"),
            online_new: sym!(lib, "ss_online_new"),
            online_free: sym!(lib, "ss_online_free"),
            stream_new: sym!(lib, "ss_stream_new"),
            stream_free: sym!(lib, "ss_stream_free"),
            feed: sym!(lib, "ss_stream_feed"),
            text: sym!(lib, "ss_stream_text"),
            reset: sym!(lib, "ss_stream_reset"),
            finish: sym!(lib, "ss_stream_finish"),
            free_text: sym!(lib, "ss_free_text"),
            _lib: lib,
        })
    }

    fn take_text(&self, p: *mut c_char) -> Option<String> {
        if p.is_null() {
            return None;
        }
        // SAFETY: a malloc'd NUL-terminated string from the shim, freed once.
        let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        unsafe { (self.free_text)(p) };
        Some(s)
    }
}

/// A non-streaming recognizer (Parakeet). Freed on drop.
pub struct Offline {
    shim: Arc<Shim>,
    ptr: *mut c_void,
}

// SAFETY: used from one thread at a time (the session thread).
unsafe impl Send for Offline {}

impl Offline {
    pub fn new(shim: Arc<Shim>, f: &Files, threads: usize) -> Result<Self, String> {
        // SAFETY: valid strings that outlive the call.
        let ptr = unsafe {
            (shim.offline_new)(
                f.encoder.as_ptr(),
                f.decoder.as_ptr(),
                f.joiner.as_ptr(),
                f.tokens.as_ptr(),
                f.model_type.as_ptr(),
                threads as c_int,
            )
        };
        if ptr.is_null() {
            return Err("sherpa-onnx could not load the model".into());
        }
        Ok(Self { shim, ptr })
    }

    pub fn decode(&self, samples: &[f32]) -> Result<String, String> {
        // SAFETY: the slice lives for the call.
        let p = unsafe {
            (self.shim.offline_decode)(self.ptr, samples.as_ptr(), samples.len() as c_int)
        };
        self.shim
            .take_text(p)
            .ok_or_else(|| "sherpa-onnx failed to decode".into())
    }
}

impl Drop for Offline {
    fn drop(&mut self) {
        // SAFETY: freed once.
        unsafe { (self.shim.offline_free)(self.ptr) };
    }
}

/// A streaming recognizer (Zipformer, Nemotron). Freed on drop.
pub struct Online {
    shim: Arc<Shim>,
    ptr: *mut c_void,
}

// SAFETY: used from one thread at a time.
unsafe impl Send for Online {}

/// One stream of an `Online` recognizer. Freed on drop.
pub struct Stream {
    shim: Arc<Shim>,
    rec: *mut c_void,
    ptr: *mut c_void,
}

// SAFETY: used from one thread at a time, while its recognizer lives.
unsafe impl Send for Stream {}

impl Online {
    pub fn new(shim: Arc<Shim>, f: &Files, threads: usize) -> Result<Self, String> {
        // SAFETY: valid strings that outlive the call.
        let ptr = unsafe {
            (shim.online_new)(
                f.encoder.as_ptr(),
                f.decoder.as_ptr(),
                f.joiner.as_ptr(),
                f.tokens.as_ptr(),
                f.model_type.as_ptr(),
                threads as c_int,
            )
        };
        if ptr.is_null() {
            return Err("sherpa-onnx could not load the streaming model".into());
        }
        Ok(Self { shim, ptr })
    }

    /// A stream; it must be dropped before this recognizer.
    pub fn stream(&self) -> Result<Stream, String> {
        // SAFETY: a live recognizer.
        let ptr = unsafe { (self.shim.stream_new)(self.ptr) };
        if ptr.is_null() {
            return Err("sherpa-onnx could not make a stream".into());
        }
        Ok(Stream {
            shim: Arc::clone(&self.shim),
            rec: self.ptr,
            ptr,
        })
    }
}

impl Drop for Online {
    fn drop(&mut self) {
        // SAFETY: freed once, after its streams (the engine drops the stream first).
        unsafe { (self.shim.online_free)(self.ptr) };
    }
}

impl Stream {
    /// Feeds samples and decodes what is ready; true at an endpoint.
    pub fn feed(&mut self, samples: &[f32]) -> bool {
        // SAFETY: live handles; the slice lives for the call.
        unsafe {
            (self.shim.feed)(self.rec, self.ptr, samples.as_ptr(), samples.len() as c_int) == 1
        }
    }

    pub fn text(&mut self) -> String {
        // SAFETY: live handles.
        let p = unsafe { (self.shim.text)(self.rec, self.ptr) };
        self.shim.take_text(p).unwrap_or_default()
    }

    pub fn reset(&mut self) {
        // SAFETY: live handles.
        unsafe { (self.shim.reset)(self.rec, self.ptr) }
    }

    pub fn finish(&mut self) {
        // SAFETY: live handles.
        unsafe { (self.shim.finish)(self.rec, self.ptr) }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: freed once.
        unsafe { (self.shim.stream_free)(self.ptr) };
    }
}
