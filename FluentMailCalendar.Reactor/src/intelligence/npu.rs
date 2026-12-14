use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::process::{Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use serde::Deserialize;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const MODEL: &str = "qnn-minilm-w8a16-0.68.0";
pub const GRANITE: &str = "qnn-granite-97m-r2-128-v1";
pub const DIMENSIONS: usize = 384;
pub const BATCH: usize = 24;
static EMBEDDER: Mutex<Option<Pipe>> = Mutex::new(None);
static GRANITE_EMBEDDER: Mutex<Option<Pipe>> = Mutex::new(None);

fn directory() -> Result<PathBuf, String> {
    Ok(std::env::current_exe()
        .map_err(|error| error.to_string())?
        .parent()
        .ok_or("Falta la carpeta de Pulse Mail.")?
        .join("npu"))
}

/// Carpeta del modelo MiniLM-v2: la descargada desde Configuración o, si no, la que venga junto a
/// la app (las compilaciones de desarrollo la preparan con `Prepare-Npu.ps1`).
fn models_directory() -> Result<PathBuf, String> {
    let downloaded = super::npu_model::downloaded_directory();
    if super::npu_model::is_complete(&downloaded) {
        return Ok(downloaded);
    }
    Ok(directory()?.join("models"))
}

/// Hay motor y modelo para usar la NPU.
pub fn model_available() -> bool {
    directory().is_ok_and(|directory| directory.join("FastMail.AI.Native.exe").is_file())
        && models_directory().is_ok_and(|models| models.join("minilm_v2.onnx").is_file())
}

pub fn granite_available() -> bool {
    cfg!(target_arch = "aarch64")
        && directory().is_ok_and(|directory| {
            directory.join("FastMail.AI.Native.exe").is_file()
                && directory.join("granite/granite-static-128.onnx").is_file()
                && directory.join("granite/tokenizer.json").is_file()
        })
}

struct Pipe {
    child: Child,
    input: mpsc::SyncSender<String>,
    output: mpsc::Receiver<String>,
    #[cfg(target_arch = "aarch64")]
    tokenizer: Option<tokenizers::Tokenizer>,
}

impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Pipe {
    fn start(model: &str) -> Result<Self, String> {
        let directory = directory()?;
        let (command, assets) = if model == GRANITE {
            ("granite-stdio", directory.join("granite"))
        } else {
            ("embed-stdio", models_directory()?)
        };
        let mut child = Command::new(directory.join("FastMail.AI.Native.exe"))
            .arg(command)
            .arg(&assets)
            .arg(crate::storage::data_dir().join("npu").join("diagnostics"))
            .current_dir(directory)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| {
                "No se pudo abrir FastMail.AI.Native. Comprueba el componente local.".to_string()
            })?;
        let mut stdin = child.stdin.take().expect("stdin configurada");
        let stdout = child.stdout.take().expect("stdout configurada");
        let (input, writer) = mpsc::sync_channel::<String>(1);
        let (reader, output) = mpsc::sync_channel(2);
        std::thread::spawn(move || {
            while let Ok(line) = writer.recv() {
                if writeln!(stdin, "{line}")
                    .and_then(|_| stdin.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if reader.send(line).is_err() {
                    break;
                }
            }
        });
        let mut pipe = Self {
            child,
            input,
            output,
            #[cfg(target_arch = "aarch64")]
            tokenizer: None,
        };
        #[derive(Deserialize)]
        struct Ready {
            model: String,
            policy: String,
            dimensions: usize,
        }
        let ready: Ready = serde_json::from_str(&pipe.receive()?)
            .map_err(|_| "El motor NPU no acreditó su sesión.")?;
        if ready.model != model || ready.policy != "NpuOnly" || ready.dimensions != DIMENSIONS {
            return Err("El motor local no acreditó el modelo solicitado en modo NpuOnly.".into());
        }
        pipe.load_tokenizer(model, &assets)?;
        Ok(pipe)
    }

    fn load_tokenizer(&mut self, model: &str, assets: &Path) -> Result<(), String> {
        if model == GRANITE {
            #[cfg(target_arch = "aarch64")]
            {
                let mut tokenizer = tokenizers::Tokenizer::from_file(assets.join("tokenizer.json"))
                    .map_err(|_| "No se pudo abrir el tokenizador de Granite.")?;
                tokenizer
                    .with_truncation(Some(tokenizers::TruncationParams {
                        max_length: 128,
                        ..Default::default()
                    }))
                    .map_err(|_| "No se pudo configurar el tokenizador de Granite.")?;
                tokenizer.with_padding(Some(tokenizers::PaddingParams {
                    strategy: tokenizers::PaddingStrategy::Fixed(128),
                    pad_id: 179935,
                    pad_token: "<|endoftext|>".into(),
                    ..Default::default()
                }));
                self.tokenizer = Some(tokenizer);
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                let _ = assets;
                return Err("Granite necesita Pulse Mail para ARM64.".into());
            }
        }
        Ok(())
    }

    fn request(&self, texts: &[String]) -> Result<String, String> {
        #[cfg(target_arch = "aarch64")]
        if let Some(tokenizer) = &self.tokenizer {
            let batch = texts
                .iter()
                .map(|text| tokenizer.encode(text.as_str(), true))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| "No se pudo tokenizar un texto para Granite.")?;
            let tokens = batch
                .iter()
                .map(|encoding| Tokens {
                    ids: encoding.get_ids(),
                    mask: encoding.get_attention_mask(),
                })
                .collect::<Vec<_>>();
            return serde_json::to_string(&tokens).map_err(|error| error.to_string());
        }
        serde_json::to_string(texts).map_err(|error| error.to_string())
    }

    fn receive(&self) -> Result<String, String> {
        self.output
            .recv_timeout(Duration::from_secs(60))
            .map_err(|_| "La sesión NPU no respondió. Comprueba su estado en Configuración.".into())
    }
}

#[cfg(target_arch = "aarch64")]
#[derive(serde::Serialize)]
struct Tokens<'a> {
    ids: &'a [u32],
    mask: &'a [u32],
}

pub fn stop() {
    for engine in [&EMBEDDER, &GRANITE_EMBEDDER] {
        engine
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
    }
}

pub fn embed(texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
    embed_with(MODEL, &EMBEDDER, texts)
}

pub fn embed_granite(texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
    embed_with(GRANITE, &GRANITE_EMBEDDER, texts)
}

fn embed_with(
    model: &str,
    engine: &Mutex<Option<Pipe>>,
    texts: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    if texts.is_empty() || texts.len() > BATCH {
        return Err("Tamaño de lote local inválido.".into());
    }
    let mut slot = engine.lock().unwrap_or_else(|error| error.into_inner());
    if slot.is_none() {
        *slot = Some(Pipe::start(model)?);
    }
    let pipe = slot.as_ref().expect("sesión NPU");
    let result = (|| {
        #[derive(Deserialize)]
        struct Response {
            vectors: Vec<Vec<f32>>,
        }
        pipe.input
            .try_send(pipe.request(texts)?)
            .map_err(|_| "La sesión NPU se cerró.".to_string())?;
        let mut response: Response = serde_json::from_str(&pipe.receive()?)
            .map_err(|_| "La NPU no pudo devolver los embeddings del lote.".to_string())?;
        if response.vectors.len() != texts.len() {
            return Err("La NPU devolvió un lote incompleto.".into());
        }
        for vector in &mut response.vectors {
            let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
            if vector.len() != DIMENSIONS || !norm.is_finite() || norm <= f32::EPSILON {
                return Err("La NPU devolvió un vector inválido.".into());
            }
            vector.iter_mut().for_each(|value| *value /= norm);
        }
        Ok(response.vectors)
    })();
    if result.is_err() {
        slot.take();
    }
    result
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Benchmark {
    status: String,
    policy: String,
    provider: String,
    backend: String,
    device_type: String,
    dimensions: usize,
    qnn_kernel_events: usize,
    embedding_ms_p50: f64,
    embedding_ms_p95: f64,
}

/// El proceso auxiliar recibe rutas locales y usa su propio corpus sintético.
pub fn benchmark() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let npu = exe
        .parent()
        .ok_or("No se encontró la carpeta de Pulse Mail.")?
        .join("npu");
    let worker = npu.join("FastMail.AI.Native.exe");
    let model = models_directory()?;
    if !worker.is_file() || !model.join("minilm_v2.onnx").is_file() {
        return Err("Falta el modelo MiniLM-v2. Descárgalo con el botón de esta tarjeta.".into());
    }
    let reports = crate::storage::data_dir().join("npu").join("diagnostics");
    let mut child = Command::new(worker)
        .arg("benchmark")
        .arg(model)
        .arg(reports)
        .current_dir(npu)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("La prueba de NPU no terminó a tiempo.".into());
            }
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("Sin diagnóstico.");
        return Err(format!(
            "La NPU no se ha podido validar. {}",
            detail.chars().take(250).collect::<String>()
        ));
    }
    let result: Benchmark = serde_json::from_slice(&output.stdout)
        .map_err(|_| "El motor devolvió un diagnóstico que Pulse Mail no reconoce.".to_string())?;
    if result.status != "verified"
        || result.policy != "NpuOnly"
        || result.provider != "QNNExecutionProvider"
        || result.backend != "htp"
        || result.device_type != "NPU"
        || result.dimensions != 384
        || result.qnn_kernel_events == 0
    {
        return Err("El diagnóstico no acredita la ejecución de MiniLM-v2 en la NPU.".into());
    }
    Ok(format!(
        "MiniLM-v2 verificado en QNN HTP. Embeddings de 384 dimensiones, mediana {:.2} ms y p95 {:.2} ms.",
        result.embedding_ms_p50, result.embedding_ms_p95
    ))
}
