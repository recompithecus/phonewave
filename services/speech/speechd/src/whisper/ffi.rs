//! speechd's whisper.cpp shim (`shim/whisper-shim.c`, ABI 1), opened at run
//! time with dlopen.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::sync::Arc;

use libloading::Library;

const ABI: c_int = 1;

type AbiFn = unsafe extern "C" fn() -> c_int;
type LoadFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type FreeFn = unsafe extern "C" fn(*mut c_void);
type MultiFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type TranscribeFn = unsafe extern "C" fn(
    *mut c_void,
    *const f32,
    c_int,
    *const c_char,
    c_int,
    *mut c_char,
) -> *mut c_char;
type FreeTextFn = unsafe extern "C" fn(*mut c_char);

pub struct Shim {
    load: LoadFn,
    free: FreeFn,
    multilingual: MultiFn,
    transcribe: TranscribeFn,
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

/// A loaded model. Freed on drop.
pub struct Model {
    shim: Arc<Shim>,
    ctx: *mut c_void,
}

// SAFETY: a whisper context is used from one thread at a time (the session
// thread); speechd never shares it.
unsafe impl Send for Model {}

impl Shim {
    pub fn open(path: &Path) -> Result<Self, String> {
        // SAFETY: the shim runs no initialisers with side effects.
        let lib = unsafe { Library::new(path) }.map_err(|e| format!("{}: {e}", path.display()))?;
        let abi: AbiFn = sym!(lib, "sw_abi");
        // SAFETY: no arguments.
        let found = unsafe { abi() };
        if found != ABI {
            return Err(format!(
                "{}: shim ABI {found}, speechd needs {ABI}",
                path.display()
            ));
        }
        Ok(Self {
            load: sym!(lib, "sw_load"),
            free: sym!(lib, "sw_free"),
            multilingual: sym!(lib, "sw_is_multilingual"),
            transcribe: sym!(lib, "sw_transcribe"),
            free_text: sym!(lib, "sw_free_text"),
            _lib: lib,
        })
    }

    pub fn load(self: &Arc<Self>, model: &Path) -> Result<Model, String> {
        let path = CString::new(model.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: a valid path string.
        let ctx = unsafe { (self.load)(path.as_ptr()) };
        if ctx.is_null() {
            return Err(format!("whisper could not load {}", model.display()));
        }
        Ok(Model {
            shim: Arc::clone(self),
            ctx,
        })
    }
}

impl Model {
    pub fn multilingual(&self) -> bool {
        // SAFETY: a live context.
        unsafe { (self.shim.multilingual)(self.ctx) != 0 }
    }

    /// Text and the language whisper used (detected for `"auto"`).
    pub fn transcribe(
        &self,
        samples: &[f32],
        language: &str,
        threads: usize,
    ) -> Result<(String, String), String> {
        let lang = CString::new(language).map_err(|e| e.to_string())?;
        let mut used = [0 as c_char; 8];
        // SAFETY: the slice, the language string and the 8-byte buffer live
        // for the call; the shim returns a malloc'd string or NULL.
        let text = unsafe {
            (self.shim.transcribe)(
                self.ctx,
                samples.as_ptr(),
                samples.len() as c_int,
                lang.as_ptr(),
                threads as c_int,
                used.as_mut_ptr(),
            )
        };
        if text.is_null() {
            return Err("whisper failed to transcribe".into());
        }
        // SAFETY: NUL-terminated strings from the shim.
        let out = unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned();
        unsafe { (self.shim.free_text)(text) };
        let used = unsafe { CStr::from_ptr(used.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        Ok((out, used))
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        // SAFETY: freed once.
        unsafe { (self.shim.free)(self.ctx) };
    }
}
