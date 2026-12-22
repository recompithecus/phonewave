//! The models speechd can download: a pinned list, one SHA-256 per file.
//! A download that does not match is thrown away. Moonshine Medium is part
//! of the system; everything here is the user's choice.

/// One file of a model, fetched into the model's folder as `name`.
#[derive(Debug)]
pub struct File {
    pub name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub size: u64,
    /// A zip to unpack into the model folder, dropping this top folder.
    pub unpack: Option<&'static str>,
}

/// A sherpa-onnx transducer's files and kind.
#[derive(Debug)]
pub struct SherpaFiles {
    pub streaming: bool,
    pub model_type: &'static str,
    pub encoder: &'static str,
    pub decoder: &'static str,
    pub joiner: &'static str,
    pub tokens: &'static str,
}

#[derive(Debug)]
pub struct Model {
    pub id: &'static str,
    pub name: &'static str,
    /// `whisper` or `moonshine` (`installed.rs` manifests).
    pub engine: &'static str,
    /// Empty: every language the engine has.
    pub languages: &'static [&'static str],
    /// Moonshine's size, for `engine = "moonshine"`.
    pub size_class: Option<&'static str>,
    /// For engines with one model file: the file the manifest names.
    pub main_file: Option<&'static str>,
    /// For sherpa-onnx models: how to run the folder.
    pub sherpa: Option<SherpaFiles>,
    pub files: &'static [File],
}

impl Model {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

macro_rules! HF_LITERAL {
    () => {
        "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1"
    };
}

macro_rules! whisper {
    ($id:literal, $name:literal, $file:literal, $sha:literal, $size:literal, $langs:expr) => {
        Model {
            id: $id,
            name: $name,
            engine: "whisper",
            languages: $langs,
            size_class: None,
            main_file: Some($file),
            sherpa: None,
            files: &[File {
                name: $file,
                url: concat!(HF_LITERAL!(), "/", $file),
                sha256: $sha,
                size: $size,
                unpack: None,
            }],
        }
    };
}

macro_rules! moonshine_file {
    ($name:literal, $sha:literal, $size:literal) => {
        File {
            name: $name,
            url: concat!(
                "https://download.moonshine.ai/model/small-streaming-en/quantized_26_11_02/",
                $name
            ),
            sha256: $sha,
            size: $size,
            unpack: None,
        }
    };
}

macro_rules! vosk {
    ($id:literal, $name:literal, $lang:literal, $dir:literal, $sha:literal, $size:literal) => {
        Model {
            id: $id,
            name: $name,
            engine: "vosk",
            languages: &[$lang],
            size_class: None,
            main_file: None,
            sherpa: None,
            files: &[File {
                name: concat!($dir, ".zip"),
                url: concat!("https://alphacephei.com/vosk/models/", $dir, ".zip"),
                sha256: $sha,
                size: $size,
                unpack: Some($dir),
            }],
        }
    };
}

macro_rules! sherpa {
    ($id:literal, $name:literal, $langs:expr, $dir:literal, $sha:literal, $size:literal, $files:expr) => {
        Model {
            id: $id,
            name: $name,
            engine: "sherpa",
            languages: $langs,
            size_class: None,
            main_file: None,
            sherpa: Some($files),
            files: &[File {
                name: concat!($dir, ".tar.bz2"),
                url: concat!(
                    "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/",
                    $dir,
                    ".tar.bz2"
                ),
                sha256: $sha,
                size: $size,
                unpack: Some($dir),
            }],
        }
    };
}

/// Parakeet TDT 0.6B v3's 25 European languages.
const PARAKEET_V3: &[&str] = &[
    "bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it", "lv", "lt", "mt",
    "pl", "pt", "ro", "sk", "sl", "es", "sv", "ru", "uk",
];

const INT8: [&str; 3] = ["encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx"];

pub const CATALOGUE: &[Model] = &[
    sherpa!(
        "parakeet-v3",
        "Parakeet TDT 0.6B v3 (25 European languages)",
        PARAKEET_V3,
        "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8",
        "a2bc508667e1016024d4a335627c1f3d866a0b9e70a2279fed299b18e756e3d1",
        488251891,
        SherpaFiles {
            streaming: false,
            model_type: "nemo_transducer",
            encoder: INT8[0],
            decoder: INT8[1],
            joiner: INT8[2],
            tokens: "tokens.txt",
        }
    ),
    sherpa!(
        "zipformer-kroko-en",
        "Zipformer Kroko (English, streaming)",
        &["en"],
        "sherpa-onnx-streaming-zipformer-en-kroko-2025-08-06",
        "c8676e5ff9ac2a85296e53ee0fd4d5fb1db6770e7a7647166eeafe349ade6834",
        57267600,
        SherpaFiles {
            streaming: true,
            model_type: "",
            encoder: "encoder.onnx",
            decoder: "decoder.onnx",
            joiner: "joiner.onnx",
            tokens: "tokens.txt",
        }
    ),
    Model {
        id: "moonshine-small",
        name: "Moonshine Small (English, streaming)",
        engine: "moonshine",
        languages: &["en"],
        size_class: Some("small"),
        main_file: None,
        sherpa: None,
        files: &[
            moonshine_file!(
                "adapter.ort",
                "100d4806a3ba19b739fa9ae5c952e4d5267983090eea4a085e08d3e0bfd6875b",
                2870320
            ),
            moonshine_file!(
                "cross_kv.ort",
                "aa0ed033b7065ef744c36dce00228c708b43f2f2410e8ec782a960105c8595f7",
                5356496
            ),
            moonshine_file!(
                "decoder_kv.ort",
                "e4fae3869851b861177b5e1619c77ec9262365b2747ec322298d11753e88b38d",
                82043616
            ),
            moonshine_file!(
                "decoder_kv_with_attention.ort",
                "c0ddf4a1435752da090b7b7600db416c8e214ff605c4da1fc0bfbdd4b5765c2e",
                81926592
            ),
            moonshine_file!(
                "encoder.ort",
                "f61486dc7b017cee99196366dcc977a173f45f2f387b0b7977695d0f0565d234",
                44148536
            ),
            moonshine_file!(
                "frontend.model.ort",
                "4a8d5ef7e99a5e3011dbf09ffac4176056587f2aec20f885d606b9f55fbed408",
                26992
            ),
            moonshine_file!(
                "frontend.weights.ort",
                "5379f3dfebe849c6cbacf84f0aa7441956f9572efe1720d44aa267e7dff93056",
                7769416
            ),
            moonshine_file!(
                "streaming_config.json",
                "26f02b6afb22d60871a5efd85c3d38e569cc0ddb6c5eb6e93d3260152ae8a47a",
                512
            ),
            moonshine_file!(
                "tokenizer.bin",
                "6884b35fd6377d4c4d32336a0bc152f36b64d1e45b6503683cdc238250a8472d",
                249974
            ),
        ],
    },
    whisper!(
        "whisper-tiny",
        "Whisper Tiny (multilingual)",
        "ggml-tiny.bin",
        "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21",
        77691713,
        &[]
    ),
    whisper!(
        "whisper-base",
        "Whisper Base (multilingual)",
        "ggml-base.bin",
        "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
        147951465,
        &[]
    ),
    whisper!(
        "whisper-small",
        "Whisper Small (multilingual; slower than speech on this phone's CPU)",
        "ggml-small.bin",
        "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
        487601967,
        &[]
    ),
    vosk!(
        "vosk-en",
        "Vosk Small English (US)",
        "en",
        "vosk-model-small-en-us-0.15",
        "30f26242c4eb449f948e42cb302dd7a686cb29a3423a8367f99ff41780942498",
        41205931
    ),
    vosk!(
        "vosk-de",
        "Vosk Small German",
        "de",
        "vosk-model-small-de-0.15",
        "b7e53c90b1f0a38456f4cd62b366ecd58803cd97cd42b06438e2c131713d5e43",
        46499967
    ),
    vosk!(
        "vosk-fr",
        "Vosk Small French",
        "fr",
        "vosk-model-small-fr-0.22",
        "cabf6180e177eb9b3a9a9d43a437bd5e549f3a7d09525e5d69a3fed787be12ad",
        42233323
    ),
    vosk!(
        "vosk-es",
        "Vosk Small Spanish",
        "es",
        "vosk-model-small-es-0.42",
        "09b239888f633ef2f0b4e09736e3d9936acfd810bc65d53fad45261762c6511f",
        39817833
    ),
    vosk!(
        "vosk-it",
        "Vosk Small Italian",
        "it",
        "vosk-model-small-it-0.22",
        "9ec65e75861d1c6c2e457cccd932705340dcdf233f5b239f00733b4de0bf3267",
        49665141
    ),
    vosk!(
        "vosk-ru",
        "Vosk Small Russian",
        "ru",
        "vosk-model-small-ru-0.22",
        "961d5ff98a17f4aa6de69864d0aa71fa5bac682301d2b5d17a3f24c5c99a46d4",
        46236750
    ),
    vosk!(
        "vosk-pt",
        "Vosk Small Portuguese",
        "pt",
        "vosk-model-small-pt-0.3",
        "6e1ce909032e1afa7a88e68a3d628ecafff302bdf195befab308826c395e93b7",
        32453112
    ),
    vosk!(
        "vosk-nl",
        "Vosk Small Dutch",
        "nl",
        "vosk-model-small-nl-0.22",
        "039811c3b829de64e4f123a9f684a53784005b212a346ac0b899dc7efce2ed0a",
        40441176
    ),
    vosk!(
        "vosk-zh",
        "Vosk Small Chinese",
        "zh",
        "vosk-model-small-cn-0.22",
        "3af8b0e7e0f835ae9d414ce5df580237a3cfb08d586c9fbbb0f7ff29ad5b14ba",
        43898754
    ),
    vosk!(
        "vosk-ja",
        "Vosk Small Japanese",
        "ja",
        "vosk-model-small-ja-0.22",
        "efa092d280153a77615e9e0c7d7283e93e600de3d19d3bec686c57ef19d52eac",
        49704573
    ),
];

pub fn find(id: &str) -> Option<&'static Model> {
    CATALOGUE.iter().find(|m| m.id == id)
}

/// The base URL the Whisper files are pinned to: commit 5359861c of
/// ggerganov/whisper.cpp on Hugging Face (checked 2026-12-21).
pub fn whisper_base() -> &'static str {
    HF_LITERAL!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_is_pinned_and_unique() {
        let mut ids = std::collections::HashSet::new();
        for m in CATALOGUE {
            assert!(ids.insert(m.id), "{} twice", m.id);
            assert!(!m.files.is_empty());
            for f in m.files {
                assert_eq!(f.sha256.len(), 64, "{}/{}", m.id, f.name);
                assert!(f.sha256.chars().all(|c| c.is_ascii_hexdigit()));
                assert!(
                    f.url.starts_with("https://") && f.url.ends_with(f.name),
                    "{}",
                    f.url
                );
                assert!(f.size > 0);
            }
            match m.engine {
                "whisper" => assert!(m.main_file.is_some()),
                "moonshine" => assert!(m.size_class.is_some()),
                "vosk" => {
                    assert!(m.files.iter().all(|f| f.unpack.is_some()) && !m.languages.is_empty())
                }
                "sherpa" => {
                    assert!(m.sherpa.is_some() && m.files.iter().all(|f| f.unpack.is_some()));
                    assert!(!m.languages.is_empty());
                }
                other => panic!("unknown engine {other}"),
            }
        }
        assert!(find("whisper-base").unwrap().url_pinned());
    }

    impl Model {
        fn url_pinned(&self) -> bool {
            self.files.iter().all(|f| !f.url.contains("/resolve/main/"))
        }
    }

    #[test]
    fn whisper_urls_use_the_pinned_commit() {
        assert!(
            find("whisper-tiny").unwrap().files[0]
                .url
                .starts_with(whisper_base())
        );
    }
}
