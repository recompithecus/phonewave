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
            files: &[File {
                name: $file,
                url: concat!(HF_LITERAL!(), "/", $file),
                sha256: $sha,
                size: $size,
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
        }
    };
}

pub const CATALOGUE: &[Model] = &[
    Model {
        id: "moonshine-small",
        name: "Moonshine Small (English, streaming)",
        engine: "moonshine",
        languages: &["en"],
        size_class: Some("small"),
        main_file: None,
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
