//! Runtime espeak-ng phonemization, mirroring the ctypes call sequence in
//! `phonemizer_fork` (espeak-ng library loading, initialization with the data
//! path, Spanish voice, IPA/stress options, `espeak_TextToPhonemes` per
//! clause). The library is loaded with `libloading`: no link-time dependency.
//!
//! espeak-ng uses global state and is not reentrant, so one engine instance
//! and one mutex guard all calls.

use std::ffi::{CStr, CString};
use std::fmt;
use std::os::raw::{c_char, c_int};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use gentle_core::voice::{ENV_ESPEAK_DATA, ENV_ESPEAK_LIBRARY, VoiceError, tokenizer};
use libloading::Library;

type Initialize = unsafe extern "C" fn(c_int, c_int, *const c_char, c_int) -> c_int;
type Info = unsafe extern "C" fn(*mut *const c_char) -> *const c_char;
type SetVoiceByName = unsafe extern "C" fn(*const c_char) -> c_int;
type TextToPhonemes = unsafe extern "C" fn(*mut *const c_char, c_int, c_int) -> *const c_char;
type Terminate = unsafe extern "C" fn() -> c_int;

pub struct Espeak {
    _library: Library,
    set_voice_by_name: SetVoiceByName,
    text_to_phonemes: TextToPhonemes,
    terminate: Option<Terminate>,
    version: (u32, u32, u32),
}

impl fmt::Debug for Espeak {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Espeak")
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

impl Drop for Espeak {
    fn drop(&mut self) {
        if let Some(terminate) = self.terminate {
            unsafe { terminate() };
        }
    }
}

impl Espeak {
    /// Load and initialize the library. `None` for `library` tries the
    /// system espeak-ng (and legacy espeak) sonames; a path overrides it.
    pub fn load(library: Option<&Path>, data_path: Option<&Path>) -> Result<Self, VoiceError> {
        let candidates = match library {
            Some(path) => vec![path.to_path_buf()],
            None => [
                "libespeak-ng.so.1",
                "libespeak.so.1",
                "libespeak-ng.so",
                "libespeak.so",
            ]
            .iter()
            .map(PathBuf::from)
            .collect(),
        };
        let mut last_error = String::new();
        for candidate in candidates {
            match unsafe { Library::new(&candidate) } {
                Ok(lib) => return Self::from_library(lib, data_path, &candidate),
                Err(err) => last_error = format!("{}: {err}", candidate.display()),
            }
        }
        Err(VoiceError::espeak_missing(&last_error))
    }

    fn from_library(
        lib: Library,
        data_path: Option<&Path>,
        candidate: &Path,
    ) -> Result<Self, VoiceError> {
        let missing = |name: &str| {
            VoiceError::espeak_missing(&format!("{} does not export {name}", candidate.display()))
        };
        let initialize: Initialize = unsafe {
            *lib.get(b"espeak_Initialize")
                .map_err(|_| missing("espeak_Initialize"))?
        };
        let set_voice_by_name: SetVoiceByName = unsafe {
            *lib.get(b"espeak_SetVoiceByName")
                .map_err(|_| missing("espeak_SetVoiceByName"))?
        };
        let text_to_phonemes: TextToPhonemes = unsafe {
            *lib.get(b"espeak_TextToPhonemes")
                .map_err(|_| missing("espeak_TextToPhonemes"))?
        };
        let terminate: Option<Terminate> =
            unsafe { lib.get(b"espeak_Terminate").ok().map(|symbol| *symbol) };
        let info: Option<Info> = unsafe { lib.get(b"espeak_Info").ok().map(|symbol| *symbol) };

        let data = match data_path {
            Some(path) => Some(
                CString::new(path.to_string_lossy().as_bytes())
                    .map_err(|err| VoiceError::espeak_missing(&err.to_string()))?,
            ),
            None => None,
        };
        // 0x02 == AUDIO_OUTPUT_SYNCHRONOUS, as in phonemizer's EspeakAPI.
        let initialized = unsafe {
            initialize(
                0x02,
                0,
                data.as_ref().map_or(std::ptr::null(), |path| path.as_ptr()),
                0,
            )
        };
        if initialized <= 0 {
            return Err(VoiceError::espeak_missing("espeak_Initialize failed"));
        }
        let version = match info {
            Some(info) => {
                let mut data_path_ptr: *const c_char = std::ptr::null();
                let version_ptr = unsafe { info(&mut data_path_ptr) };
                if version_ptr.is_null() {
                    (1, 49, 0)
                } else {
                    parse_version(&unsafe { CStr::from_ptr(version_ptr) }.to_string_lossy())
                }
            }
            None => (1, 49, 0),
        };
        Ok(Self {
            _library: lib,
            set_voice_by_name,
            text_to_phonemes,
            terminate,
            version,
        })
    }

    /// Phonemize a single clause. The caller holds the global espeak lock.
    pub fn phonemize(&self, text: &str, lang: &str) -> Result<String, VoiceError> {
        let voice = CString::new(lang)
            .map_err(|err| VoiceError::new(format!("invalid espeak-ng voice {lang:?}: {err}")))?;
        if unsafe { (self.set_voice_by_name)(voice.as_ptr()) } != 0 {
            return Err(VoiceError::new(format!("invalid espeak-ng voice {lang:?}")));
        }
        // IPA (0x02) with '_' between phonemes; espeak <= 1.48.3 uses the
        // legacy mode from phonemizer's wrapper.
        let phonemes_mode = if self.version <= (1, 48, 3) {
            0x03 | 0x01 << 4
        } else {
            ((u32::from(b'_')) as c_int) << 8 | 0x02
        };

        let mut output = String::new();
        for (clause, mark) in split_clauses(text) {
            if !clause.trim().is_empty() {
                let raw = self.clause_phonemes(&clause, phonemes_mode)?;
                output.push_str(postprocess_line(&raw).trim_end());
            }
            output.push_str(&mark);
        }
        let vocab = tokenizer::vocab();
        Ok(output
            .chars()
            .filter(|ch| vocab.contains_key(ch))
            .collect::<String>()
            .trim()
            .to_owned())
    }

    fn clause_phonemes(&self, clause: &str, mode: c_int) -> Result<String, VoiceError> {
        let text = CString::new(clause)
            .map_err(|err| VoiceError::new(format!("phonemization failed ({err})")))?;
        let mut cursor = text.as_ptr();
        let mut chunks = Vec::new();
        for _ in 0..4096 {
            let previous = cursor;
            let result = unsafe { (self.text_to_phonemes)(&mut cursor, 1, mode) };
            if !result.is_null() {
                let chunk = unsafe { CStr::from_ptr(result) }.to_string_lossy();
                if !chunk.is_empty() {
                    chunks.push(chunk.into_owned());
                }
            }
            if cursor.is_null() || cursor == previous {
                break;
            }
        }
        Ok(chunks.join(" "))
    }
}

fn parse_version(raw: &str) -> (u32, u32, u32) {
    let mut parts = raw.split('.').map(|part| {
        part.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse::<u32>()
            .unwrap_or(0)
    });
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

fn is_punctuation_mark(ch: char) -> bool {
    matches!(
        ch,
        ';' | ':'
            | ','
            | '.'
            | '!'
            | '?'
            | '¡'
            | '¿'
            | '—'
            | '…'
            | '"'
            | '«'
            | '»'
            | '“'
            | '”'
            | '('
            | ')'
            | '{'
            | '}'
            | '['
            | ']'
    )
}

/// `Punctuation.preserve` from phonemizer: split text into clauses at groups
/// of punctuation marks, keeping each mark group for restoration afterwards.
fn split_clauses(text: &str) -> Vec<(String, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut clauses = Vec::new();
    let mut current = String::new();
    let mut index = 0;
    while index < chars.len() {
        if is_punctuation_mark(chars[index]) {
            let mut mark = String::new();
            while current.ends_with(char::is_whitespace) {
                mark.insert(0, current.pop().unwrap());
            }
            while index < chars.len()
                && (is_punctuation_mark(chars[index]) || chars[index].is_whitespace())
            {
                mark.push(chars[index]);
                index += 1;
            }
            clauses.push((std::mem::take(&mut current).trim().to_owned(), mark));
        } else {
            current.push(chars[index]);
            index += 1;
        }
    }
    clauses.push((current.trim().to_owned(), String::new()));
    clauses
}

fn collapse_underscores(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut previous_underscore = false;
    for ch in line.chars() {
        if ch == '_' {
            if !previous_underscore {
                out.push(ch);
            }
            previous_underscore = true;
        } else {
            out.push(ch);
            previous_underscore = false;
        }
    }
    out
}

/// `EspeakBackend._postprocess_line` with phonemizer's default separators:
/// IPA phonemes separated by '_', words by ' ', stresses preserved.
fn postprocess_line(raw: &str) -> String {
    let line = raw.trim().replace('\n', " ").replace("  ", " ");
    collapse_underscores(&line)
        .replace("_ ", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn library_override() -> Option<PathBuf> {
    std::env::var_os(ENV_ESPEAK_LIBRARY).map(PathBuf::from)
}

fn data_override() -> Option<PathBuf> {
    std::env::var_os(ENV_ESPEAK_DATA)
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("ESPEAK_DATA_PATH")
                .map(PathBuf::from)
                .filter(|path| path.is_dir())
        })
        .or_else(|| {
            [
                "/usr/lib/espeak-ng-data",
                "/usr/share/espeak-ng-data",
                "/usr/local/lib/espeak-ng-data",
                "/usr/local/share/espeak-ng-data",
            ]
            .iter()
            .map(PathBuf::from)
            .find(|path| path.is_dir())
        })
}

static ENGINE: OnceLock<Result<Espeak, VoiceError>> = OnceLock::new();
static LOCK: Mutex<()> = Mutex::new(());

/// Public phonemizer: one cached engine, one global lock, exact ctypes
/// sequence. A missing library raises the pacman install instruction.
pub fn phonemize(text: &str, lang: &str) -> Result<String, VoiceError> {
    let _guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let engine = ENGINE.get_or_init(|| {
        let library = library_override();
        let data = data_override();
        Espeak::load(library.as_deref(), data.as_deref())
    });
    engine.as_ref().map_err(Clone::clone)?.phonemize(text, lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_espeak_library_tells_user_to_install_it() {
        let err = Espeak::load(Some(Path::new("/tmp/nova-no-espeak.so.1")), None).unwrap_err();
        assert!(err.message().contains("sudo pacman -S espeak-ng"), "{err}");
        assert!(err.message().contains("NOVA_ESPEAK_LIBRARY"), "{err}");
    }

    #[test]
    fn clauses_keep_punctuation_with_the_preceding_text() {
        assert_eq!(
            split_clauses("hola, mundo!"),
            [
                ("hola".to_owned(), ", ".to_owned()),
                ("mundo".to_owned(), "!".to_owned()),
                (String::new(), String::new())
            ]
        );
    }

    #[test]
    fn postprocess_collapses_word_and_phoneme_separators() {
        assert_eq!(postprocess_line("  ˈo_la__ mu_ndo  \n"), "ˈo_la mu_ndo");
    }

    #[test]
    fn version_parsing_handles_espeak_suffixes() {
        assert_eq!(parse_version("1.49.2"), (1, 49, 2));
        assert_eq!(parse_version("1.48-dev"), (1, 48, 0));
    }
}
