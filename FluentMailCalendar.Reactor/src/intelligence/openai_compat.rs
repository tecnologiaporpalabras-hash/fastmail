//! Cliente del formato `/chat/completions` de OpenAI, que hablan DeepSeek, Ollama, LM Studio y casi
//! todos los demas. Las diferencias de cada uno se resuelven aqui y no en las funciones de la app.

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Value, json};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use super::provider::{
    AiProvider, ChatRequest, ChatResponse, ConnectionReport, ModelInfo, ProviderKind, Usage,
};

static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
static LOCAL_AGENT: OnceLock<ureq::Agent> = OnceLock::new();

/// Mismo TLS que Graph (native-tls con las raices de Windows), pero agente propio: una respuesta
/// lenta de un modelo no debe ocupar el de la sincronizacion.
fn agent(local: bool) -> &'static ureq::Agent {
    let slot = if local { &LOCAL_AGENT } else { &AGENT };
    slot.get_or_init(|| {
        let config = ureq::config::Config::builder()
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(120)))
            .timeout_connect(Some(Duration::from_secs(10)));
        let config = if local { config.proxy(None) } else { config };
        config.build().new_agent()
    })
}

pub struct OpenAiCompatible {
    kind: ProviderKind,
    base_url: String,
    api_key: String,
}

impl OpenAiCompatible {
    pub fn new(kind: ProviderKind, base_url: &str, api_key: &str) -> Result<Self, String> {
        let base_url = base_url.trim().trim_end_matches('/').to_string();
        let base_url = if base_url.is_empty() { kind.default_base_url().to_string() } else { base_url };
        validate_base_url(kind, &base_url)?;
        if !kind.is_local() && api_key.trim().is_empty() {
            return Err(format!("Falta la clave de API de {}.", kind.label()));
        }
        Ok(Self { kind, base_url, api_key: api_key.trim().to_string() })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn get(&self, path: &str) -> Result<Value, String> {
        let mut request = agent(self.kind.is_local()).get(&self.url(path));
        if !self.api_key.is_empty() {
            request = request.header("Authorization", &format!("Bearer {}", self.api_key));
        }
        self.read(request.call())
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        let mut request = agent(self.kind.is_local()).post(&self.url(path));
        if !self.api_key.is_empty() {
            request = request.header("Authorization", &format!("Bearer {}", self.api_key));
        }
        self.read(request.send_json(body))
    }

    fn read(&self, result: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Value, String> {
        let mut response = result.map_err(|error| self.transport_error(&error.to_string()))?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().map_err(|error| error.to_string())?;
        if !(200..300).contains(&status) {
            return Err(http_error(self.kind, status, &text));
        }
        serde_json::from_str(&text).map_err(|_| format!("{} devolvió una respuesta que no se entiende.", self.kind.label()))
    }

    fn transport_error(&self, detail: &str) -> String {
        if self.kind.is_local() {
            format!("No se pudo conectar con {} en {}. ¿Está abierto? ({detail})", self.kind.label(), self.base_url)
        } else {
            format!("No se pudo conectar con {}: {detail}", self.kind.label())
        }
    }
}

pub fn validate_base_url(kind: ProviderKind, base_url: &str) -> Result<(), String> {
    let uri: ureq::http::Uri = base_url.parse().map_err(|_| "La dirección del servicio no es válida.")?;
    let host = uri.host().ok_or("Falta el servidor en la dirección del servicio.")?;
    if uri.query().is_some() || uri.authority().is_some_and(|authority| authority.as_str().contains('@')) {
        return Err("Escribe una URL base sin credenciales ni parámetros.".into());
    }
    let loopback = host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "[::1]");
    let scheme = uri.scheme_str();
    if kind.is_local() {
        return if loopback && matches!(scheme, Some("http" | "https")) {
            Ok(())
        } else {
            Err("El modelo local debe estar en localhost (127.0.0.1 o [::1]).".into())
        };
    }
    if scheme == Some("https") || (loopback && scheme == Some("http") && kind == ProviderKind::OpenAiCompatible) {
        return Ok(());
    }
    Err("La dirección debe empezar por https:// (o ser http://localhost para un modelo local).".into())
}

fn http_error(kind: ProviderKind, status: u16, body: &str) -> String {
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| value["error"]["message"].as_str().or(value["error"].as_str()).map(str::to_string))
        .unwrap_or_default();
    let name = kind.label();
    let reason = match status {
        401 | 403 => format!("{name} rechazó la clave de API."),
        402 => format!("La cuenta de {name} no tiene saldo."),
        404 => format!("{name} no encuentra ese modelo o esa dirección."),
        429 => format!("{name} pide esperar: demasiadas peticiones seguidas."),
        500..=599 => format!("{name} tiene un problema temporal ({status})."),
        _ => format!("{name} respondió con el error {status}."),
    };
    if detail.is_empty() { reason } else { format!("{reason} {detail}") }
}

/// Cuerpo de la peticion. Separado para probarlo sin red.
pub fn chat_body(kind: ProviderKind, request: &ChatRequest) -> Value {
    let messages: Vec<Value> = request
        .messages
        .iter()
        .map(|message| json!({ "role": message.role.as_str(), "content": message.content }))
        .collect();
    let mut body = json!({
        "model": request.model,
        "messages": messages,
        "max_tokens": request.max_tokens,
        "temperature": request.temperature,
        "stream": false,
    });
    if request.json && kind.capabilities().json_output {
        body["response_format"] = json!({ "type": "json_object" });
    }
    if kind == ProviderKind::DeepSeek {
        // DeepSeek razona por defecto; para clasificar o resumir solo encarece y retrasa.
        body["reasoning_effort"] = json!(if request.reasoning { "high" } else { "none" });
    }
    body
}

/// Quita el razonamiento que algunos modelos locales (Qwen3, DeepSeek-R1 destilado) escriben
/// dentro de la respuesta.
pub fn strip_thinking(content: &str) -> String {
    let mut text = content.to_string();
    while let Some(start) = text.find("<think>") {
        match text[start..].find("</think>") {
            Some(end) => text.replace_range(start..start + end + "</think>".len(), ""),
            None => {
                text.truncate(start);
                break;
            }
        }
    }
    text.trim().to_string()
}

pub fn parse_chat_response(value: &Value) -> Result<ChatResponse, String> {
    let content = value["choices"][0]["message"]["content"].as_str().unwrap_or_default();
    let usage = &value["usage"];
    Ok(ChatResponse {
        content: strip_thinking(content),
        model: value["model"].as_str().unwrap_or_default().to_string(),
        usage: Usage {
            prompt_tokens: usage["prompt_tokens"].as_u64().unwrap_or(0),
            cached_tokens: usage["prompt_cache_hit_tokens"]
                .as_u64()
                .or_else(|| usage["prompt_tokens_details"]["cached_tokens"].as_u64())
                .unwrap_or(0),
            completion_tokens: usage["completion_tokens"].as_u64().unwrap_or(0),
        },
    })
}

impl AiProvider for OpenAiCompatible {
    fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn chat(&self, request: &ChatRequest) -> Result<ChatResponse, String> {
        let body = chat_body(self.kind, request);
        let mut response = parse_chat_response(&self.post("/chat/completions", &body)?)?;
        // En modo JSON, DeepSeek puede devolver el contenido vacio: se reintenta una vez.
        if self.kind == ProviderKind::DeepSeek && request.json && response.content.is_empty() {
            if let Ok(value) = self.post("/chat/completions", &body) {
                let retry = parse_chat_response(&value)?;
                response.content = retry.content;
                response.usage.prompt_tokens += retry.usage.prompt_tokens;
                response.usage.cached_tokens += retry.usage.cached_tokens;
                response.usage.completion_tokens += retry.usage.completion_tokens;
            }
        }
        Ok(response)
    }

    fn embed(&self, model: &str, inputs: &[String]) -> Result<Vec<Vec<f32>>, String> {
        if !self.capabilities().embeddings {
            return Err(format!("{} no ofrece embeddings: usa un modelo local para la búsqueda semántica.", self.kind.label()));
        }
        let value = self.post("/embeddings", &json!({ "model": model, "input": inputs }))?;
        let data = value["data"].as_array().ok_or("Respuesta de embeddings sin datos.")?;
        Ok(data
            .iter()
            .map(|item| {
                item["embedding"]
                    .as_array()
                    .map(|numbers| numbers.iter().filter_map(Value::as_f64).map(|n| n as f32).collect())
                    .unwrap_or_default()
            })
            .collect())
    }

    fn test_connection(&self) -> Result<ConnectionReport, String> {
        let value = self.get("/models")?;
        let models = value["data"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        Some(ModelInfo {
                            id: item["id"].as_str()?.to_string(),
                            context_tokens: item["context_window"].as_u64(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let balance = if self.kind == ProviderKind::DeepSeek {
            self.get("/user/balance").ok().and_then(|value| format_balance(&value))
        } else {
            None
        };
        Ok(ConnectionReport { models, balance })
    }
}

fn format_balance(value: &Value) -> Option<String> {
    let infos = value["balance_infos"].as_array()?;
    let parts: Vec<String> = infos
        .iter()
        .filter_map(|info| Some(format!("{} {}", info["total_balance"].as_str()?, info["currency"].as_str()?)))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" + "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intelligence::provider::ChatMessage;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    fn request(json: bool) -> ChatRequest {
        ChatRequest {
            model: "deepseek-flash".into(),
            messages: vec![ChatMessage::system("s"), ChatMessage::user("u")],
            json,
            max_tokens: 100,
            temperature: 0.2,
            reasoning: false,
        }
    }

    #[test]
    fn deepseek_body_disables_reasoning_and_asks_for_json() {
        let body = chat_body(ProviderKind::DeepSeek, &request(true));
        assert_eq!(body["reasoning_effort"], "none");
        assert_eq!(body["response_format"]["type"], "json_object");
        assert_eq!(body["messages"][1]["role"], "user");
    }

    #[test]
    fn generic_provider_gets_no_vendor_parameters() {
        let body = chat_body(ProviderKind::OpenAiCompatible, &request(true));
        assert!(body.get("reasoning_effort").is_none());
        assert!(body.get("response_format").is_none());
    }

    #[test]
    fn rejects_plain_http_to_remote_hosts() {
        assert!(validate_base_url(ProviderKind::DeepSeek, "http://api.deepseek.com").is_err());
        assert!(validate_base_url(ProviderKind::Ollama, "http://localhost:11434/v1").is_ok());
        assert!(validate_base_url(ProviderKind::Ollama, "http://localhost.evil.com/v1").is_err());
        assert!(validate_base_url(ProviderKind::Ollama, "http://192.168.1.5:11434").is_err());
        assert!(validate_base_url(ProviderKind::Ollama, "https://example.com/v1").is_err());
        assert!(validate_base_url(ProviderKind::Ollama, "http://localhost:11434@example.com/v1").is_err());
        assert!(validate_base_url(ProviderKind::LmStudio, "http://[::1]:1234/v1").is_ok());
        assert!(validate_base_url(ProviderKind::DeepSeek, "https://api.deepseek.com").is_ok());
    }

    #[test]
    fn remote_provider_requires_key() {
        assert!(OpenAiCompatible::new(ProviderKind::DeepSeek, "", "").is_err());
        assert!(OpenAiCompatible::new(ProviderKind::Ollama, "", "").is_ok());
    }

    #[test]
    fn strips_thinking_blocks() {
        assert_eq!(strip_thinking("<think>hmm</think>\n{\"a\":1}"), "{\"a\":1}");
        assert_eq!(strip_thinking("hola <think>sin cerrar"), "hola");
    }

    #[test]
    fn parses_usage_with_cache_hits() {
        let value = json!({
            "model": "deepseek-flash",
            "choices": [{"message": {"content": "hola"}}],
            "usage": {"prompt_tokens": 100, "prompt_cache_hit_tokens": 60, "completion_tokens": 7}
        });
        let response = parse_chat_response(&value).unwrap();
        assert_eq!(response.usage, Usage { prompt_tokens: 100, cached_tokens: 60, completion_tokens: 7 });
    }

    /// Servidor de una sola peticion que contesta con `reply` y devuelve lo que recibio.
    fn one_shot_server(status: u16, reply: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.to_ascii_lowercase().starts_with("content-length:") {
                    length = line[15..].trim().parse().unwrap();
                }
                head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let mut stream = stream;
            write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
            head + &String::from_utf8(body).unwrap()
        });
        (address, handle)
    }

    #[test]
    fn chat_round_trip_against_local_server() {
        let (address, server) = one_shot_server(
            200,
            r#"{"model":"qwen3:0.6b","choices":[{"message":{"content":"<think>x</think>Resumen"}}],"usage":{"prompt_tokens":12,"completion_tokens":3}}"#,
        );
        let provider = OpenAiCompatible::new(ProviderKind::Ollama, &address, "").unwrap();
        let response = provider.chat(&request(false)).unwrap();
        assert_eq!(response.content, "Resumen");
        assert_eq!(response.usage.prompt_tokens, 12);
        let seen = server.join().unwrap();
        assert!(seen.starts_with("POST /chat/completions"));
        assert!(!seen.to_ascii_lowercase().contains("authorization"), "un modelo local no recibe clave");
    }

    #[test]
    fn explains_missing_balance() {
        let (address, server) = one_shot_server(402, r#"{"error":{"message":"Insufficient Balance"}}"#);
        let provider = OpenAiCompatible::new(ProviderKind::OpenAiCompatible, &address, "k").unwrap();
        let error = provider.chat(&request(false)).unwrap_err();
        assert!(error.contains("no tiene saldo"), "{error}");
        assert!(server.join().unwrap().contains("Bearer k"));
    }
}
