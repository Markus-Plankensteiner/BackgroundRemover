//! The AI models: what they are, where they come from, and downloading them.

use crate::patch;
use crate::settings::data_dir;
use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Id {
    Ben3,
    Lucida,
    Sam2,
    Sam3,
}

pub struct Remote {
    repo: &'static str,
    /// Fixed version of the repository, so the file can never change under us.
    commit: &'static str,
    path: &'static str,
    pub name: &'static str,
    pub size: u64,
    sha256: &'static str,
    patch: Option<Patch>,
}

struct Patch {
    data: &'static [u8],
    size: u64,
    sha256: &'static str,
}

pub struct Model {
    pub id: Id,
    pub folder: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    /// Where people can read about it and download by hand.
    pub page: &'static str,
    pub licence: &'static str,
    pub licence_page: &'static str,
    /// Graphics memory it needs at most, in megabytes. Measured with examples/bench.rs.
    pub memory: u32,
    pub files: &'static [Remote],
}

const LUCIDA: &str = "PinkPixel/lucida-onnx";
const SAM2: &str = "onnx-community/sam2.1-hiera-large-ONNX";
const SAM2_COMMIT: &str = "f77aa0cb60f91ab60413af243026a393424ab069";
const SAM3: &str = "CardAnvilModels/sam3-ONNX";
const SAM3_COMMIT: &str = "6ff9fa6c38ffbb4bedbcb6734fd39484e3ad8931";

pub static MODELS: [Model; 4] = [
    Model {
        id: Id::Ben3,
        folder: "ben3",
        name: "BEN3",
        about: "Clean cutouts of people, animals and products. Fast and small.",
        page: "https://huggingface.co/geek-at/BEN3-ONNX",
        licence: "DINOv3 License",
        licence_page: "https://huggingface.co/geek-at/BEN3-ONNX/blob/main/LICENSE.md",
        memory: 2556,
        files: &[Remote {
            repo: "geek-at/BEN3-ONNX",
            commit: "497d28ec0c6a0c0c154a687a56550392c040fc79",
            path: "onnx/model_fp16.onnx",
            name: "model.onnx",
            size: 216_904_922,
            sha256: "11fe05150ad79bc12ff1b700e0d3e1d01994018723726c4533b4cf158b151005",
            patch: Some(Patch {
                data: include_bytes!("../assets/patches/ben3.brp"),
                size: 216_957_747,
                sha256: "db1e68890f5948fe2db764834fdc4ae898932bec9af1e9bdf78d3a2306ce5936",
            }),
        }],
    },
    Model {
        id: Id::Lucida,
        folder: "lucida",
        name: "Lucida",
        about: "Glass, glow, effects, logos and drawings. Keeps see-through areas see-through.",
        page: "https://huggingface.co/PinkPixel/lucida-onnx",
        licence: "Apache 2.0",
        licence_page: "https://huggingface.co/PinkPixel/lucida-onnx/blob/main/LICENSE",
        memory: 3402,
        files: &[Remote {
            repo: LUCIDA,
            commit: "42f92b377898f217c3c0d58f42613e3c58e9583c",
            path: "model_fp16.onnx",
            name: "model.onnx",
            size: 471_317_320,
            sha256: "85568e0498fba317c544b7261ad94954000634d57659752dafd294f00d27141e",
            patch: Some(Patch {
                data: include_bytes!("../assets/patches/lucida.brp"),
                size: 494_660_374,
                sha256: "2b65d7ad398d78ec10d1f2669335ed86d9bf5f54af02052541cd80b032d3314c",
            }),
        }],
    },
    Model {
        id: Id::Sam2,
        folder: "sam2",
        name: "SAM 2.1",
        about: "Finds the separate parts of a picture and selects what you click on.",
        page: "https://huggingface.co/onnx-community/sam2.1-hiera-large-ONNX",
        licence: "Apache 2.0",
        licence_page: "https://github.com/facebookresearch/sam2/blob/main/LICENSE",
        memory: 1726,
        files: &[
            Remote {
                repo: SAM2,
                commit: SAM2_COMMIT,
                path: "onnx/vision_encoder_fp16.onnx",
                name: "encoder.onnx",
                size: 1_106_759,
                sha256: "fd03090acb1ffff8e2dd8925602a67cb6523904417fceddb9811c67b487d2c37",
                patch: None,
            },
            // The models look for their weights under exactly these names.
            Remote {
                repo: SAM2,
                commit: SAM2_COMMIT,
                path: "onnx/vision_encoder_fp16.onnx_data",
                name: "vision_encoder_fp16.onnx_data",
                size: 444_268_128,
                sha256: "582e72fd400e4012cedeb9109b0e7cbe61100bd7b1fe2dcf35a42ff6381fd472",
                patch: None,
            },
            Remote {
                repo: SAM2,
                commit: SAM2_COMMIT,
                path: "onnx/prompt_encoder_mask_decoder_fp16.onnx",
                name: "decoder.onnx",
                size: 229_799,
                sha256: "36c4864d9c5cd595ed747d653013103bbd1758979e4d4d21e3d21ad5350321c4",
                patch: Some(Patch {
                    data: include_bytes!("../assets/patches/sam2_decoder.brp"),
                    size: 230_265,
                    sha256: "6ae3ffe13eef566979eba1ed0c13bce5596fd88fb8051d203c03be50b21767bf",
                }),
            },
            Remote {
                repo: SAM2,
                commit: SAM2_COMMIT,
                path: "onnx/prompt_encoder_mask_decoder_fp16.onnx_data",
                name: "prompt_encoder_mask_decoder_fp16.onnx_data",
                size: 10_454_016,
                sha256: "28f156dbd9c5165a97f889a3bc834b6b8004b90ff9139bb81e0c2b109966cbeb",
                patch: None,
            },
        ],
    },
    Model {
        id: Id::Sam3,
        folder: "sam3",
        name: "SAM 3",
        about: "Finds everything that matches your words, such as \"cat\" or \"man with red hat\".",
        page: "https://huggingface.co/CardAnvilModels/sam3-ONNX",
        licence: "SAM License",
        licence_page: "https://huggingface.co/CardAnvilModels/sam3-ONNX/blob/main/LICENSE",
        memory: 2232,
        files: &[
            Remote {
                repo: SAM3,
                commit: SAM3_COMMIT,
                path: "tokenizer.json",
                name: "tokenizer.json",
                size: 3_642_073,
                sha256: "6d9109cc838977f3ca94a379eec36aecc7c807e1785cd729660ca2fc0171fb35",
                patch: None,
            },
            Remote {
                repo: SAM3,
                commit: SAM3_COMMIT,
                path: "onnx/detector_fp16.onnx",
                name: "detector.onnx",
                size: 54_124_388,
                sha256: "89991506cc7e54e828227ca12a4ae015f4107b67a4216b9c2906ce7f7e349d17",
                patch: Some(Patch {
                    data: include_bytes!("../assets/patches/sam3_detector.brp"),
                    size: 54_124_388,
                    sha256: "ea6fc320f416ffa11e52aa5cd1d828f3d8219276765939e616cc3995d71e95ea",
                }),
            },
            Remote {
                repo: SAM3,
                commit: SAM3_COMMIT,
                path: "onnx/text_q8f16.onnx",
                name: "text.onnx",
                size: 411_216_397,
                sha256: "2626b5d0941ad4a63b1eddd1e1d04aa08623df3b4270fcf3516a77558ae4dbc2",
                patch: Some(Patch {
                    data: include_bytes!("../assets/patches/sam3_text.brp"),
                    size: 411_216_397,
                    sha256: "3b81ae60cb8c59789f0fc3137e01267e1b7aaa310e444c26f88f6990b05eae6d",
                }),
            },
            Remote {
                repo: SAM3,
                commit: SAM3_COMMIT,
                path: "onnx/vision_fp16.onnx",
                name: "vision.onnx",
                size: 914_738_433,
                sha256: "02e1573a208a702dfbed03349fcbcf0b9bc228ee1ce24a6809b871f0cb1564fa",
                patch: Some(Patch {
                    data: include_bytes!("../assets/patches/sam3_vision.brp"),
                    size: 914_705_307,
                    sha256: "ee993f128de935ed17ba810e2965c2bb15b0d49364714ef27a916c8e47a75fe3",
                }),
            },
        ],
    },
];

pub fn model(id: Id) -> &'static Model {
    MODELS.iter().find(|m| m.id == id).expect("every model is listed")
}

impl Remote {
    fn url(&self) -> String {
        format!("https://huggingface.co/{}/resolve/{}/{}", self.repo, self.commit, self.path)
    }

    fn final_size(&self) -> u64 {
        self.patch.as_ref().map_or(self.size, |p| p.size)
    }
}

impl Model {
    pub fn dir(&self) -> PathBuf {
        data_dir().join("models").join(self.folder)
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.dir().join(name)
    }

    fn has(&self, f: &Remote) -> bool {
        // The content was checked when it was downloaded.
        std::fs::metadata(self.file(f.name)).is_ok_and(|m| m.len() == f.final_size())
    }

    pub fn installed(&self) -> bool {
        self.files.iter().all(|f| self.has(f))
    }

    /// Size of the whole download in bytes.
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    pub fn remove(&self) -> Result<()> {
        let d = self.dir();
        if d.exists() {
            std::fs::remove_dir_all(&d).with_context(|| format!("could not delete {}", d.display()))?;
        }
        Ok(())
    }

    /// Downloads whatever is missing. Picks up where an earlier attempt stopped. `progress` gets the bytes done.
    pub fn download(&self, stop: &AtomicBool, progress: impl Fn(u64)) -> Result<()> {
        std::fs::create_dir_all(self.dir()).with_context(|| format!("could not create {}", self.dir().display()))?;
        let mut before = 0;
        for f in self.files {
            if !self.has(f) {
                self.fetch(f, stop, &|n| progress(before + n)).with_context(|| format!("{} could not be downloaded", self.name))?;
            }
            before += f.size;
            progress(before);
        }
        Ok(())
    }

    fn fetch(&self, f: &Remote, stop: &AtomicBool, progress: &dyn Fn(u64)) -> Result<()> {
        let part = self.file(&format!("{}.part", f.name));
        let mut tries = 0;
        loop {
            let have = std::fs::metadata(&part).map_or(0, |m| m.len());
            if have > f.size {
                std::fs::remove_file(&part)?;
                continue;
            }
            if have == f.size {
                break;
            }
            match read_from(&f.url(), have, &part, stop, progress) {
                Ok(()) => {}
                Err(e) if stop.load(Ordering::Relaxed) || e.is::<Final>() => return Err(e),
                Err(e) => {
                    // Whatever arrived counts, so a slow or shaky connection still gets there.
                    let more = std::fs::metadata(&part).map_or(0, |m| m.len()) > have;
                    tries = if more { 0 } else { tries + 1 };
                    if tries >= 4 {
                        return Err(e);
                    }
                    std::thread::sleep(Duration::from_secs(1 << tries));
                }
            }
        }
        let sum = file_sha256(&part, stop)?;
        if sum != f.sha256 {
            std::fs::remove_file(&part)?;
            bail!("the downloaded file is damaged. Please try again.");
        }
        let done = self.file(f.name);
        match &f.patch {
            None => std::fs::rename(&part, &done)?,
            Some(p) => {
                let tmp = self.file(&format!("{}.new", f.name));
                let (size, sum) = patch::apply(&part, p.data, &tmp)?;
                if size != p.size || sum != p.sha256 {
                    let _ = std::fs::remove_file(&tmp);
                    bail!("the model could not be optimized");
                }
                std::fs::rename(&tmp, &done)?;
                std::fs::remove_file(&part)?;
            }
        }
        Ok(())
    }
}

/// An answer that trying again will not change.
#[derive(Debug)]
struct Final(String);
impl std::fmt::Display for Final {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Final {}

fn read_from(url: &str, have: u64, part: &std::path::Path, stop: &AtomicBool, progress: &dyn Fn(u64)) -> Result<()> {
    let mut q = crate::web::agent().get(url);
    if have > 0 {
        q = q.header("Range", format!("bytes={have}-"));
    }
    let r = q.call().map_err(|e| anyhow!("no connection to Hugging Face ({e})"))?;
    let code = r.status().as_u16();
    match code {
        200 | 206 => {}
        401 | 403 => return Err(Final("Hugging Face asks for a login for this model. Please open the model's page.".into()).into()),
        404 | 410 => return Err(Final("the model is no longer available at Hugging Face".into()).into()),
        _ => bail!("Hugging Face answered with error {code}"),
    }
    let mut have = if code == 206 { have } else { 0 };
    let o = if code == 206 { std::fs::OpenOptions::new().create(true).append(true).open(part) } else { std::fs::File::create(part) };
    let mut o = o.with_context(|| format!("could not write {}", part.display()))?;
    let mut body = r.into_body().into_reader();
    let mut buf = vec![0u8; 1 << 18];
    let mut shown = Instant::now();
    loop {
        if stop.load(Ordering::Relaxed) {
            bail!("stopped");
        }
        let n = body.read(&mut buf).map_err(|e| anyhow!("the connection broke off ({e})"))?;
        if n == 0 {
            progress(have);
            return Ok(());
        }
        o.write_all(&buf[..n]).map_err(|e| Final(format!("could not write the model to disk: {e}")))?;
        have += n as u64;
        if shown.elapsed() > Duration::from_millis(100) {
            shown = Instant::now();
            progress(have);
        }
    }
}

fn file_sha256(p: &std::path::Path, stop: &AtomicBool) -> Result<String> {
    let mut f = std::fs::File::open(p)?;
    let (mut h, mut buf) = (Sha256::new(), vec![0u8; 1 << 20]);
    loop {
        if stop.load(Ordering::Relaxed) {
            bail!("stopped");
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(patch::hex(&h.finalize()));
        }
        h.update(&buf[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_is_complete() {
        for m in &MODELS {
            assert!(m.memory < 4096, "{} needs too much graphics memory", m.name);
            assert!(m.page.starts_with("https://") && m.licence_page.starts_with("https://"));
            for f in m.files {
                assert_eq!((f.sha256.len(), f.commit.len()), (64, 40));
                assert!(f.url().starts_with("https://huggingface.co/") && f.size > 0);
                if let Some(p) = &f.patch {
                    assert_eq!(p.sha256.len(), 64);
                    // Weights must never be part of the program.
                    assert!(p.data.len() < 500_000);
                }
            }
        }
        assert_eq!(model(Id::Sam3).name, "SAM 3");
    }
}
