//! Contrato comun de los proveedores de modelos. La app solo habla con `AiProvider`: cambiar de
//! DeepSeek a un modelo local, o anadir otro proveedor, no toca las funciones que lo usan.

use serde::{Deserialize, Serialize};

/// Tipos de proveedor. Todos los de hoy hablan el formato de OpenAI (`/chat/completions`), asi que
/// comparten cliente; lo que cambia son la URL, las capacidades y los parametros propios.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    #[default]
    DeepSeek,
    /// Ollama en este equipo (`http://localhost:11434/v1`).
    Ollama,
    /// LM Studio en este equipo (`http://localhost:1234/v1`).
    LmStudio,
    /// Cualquier servicio compatible con la API de OpenAI.
    OpenAiCompatible,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 4] = [Self::DeepSeek, Self::Ollama, Self::LmStudio, Self::OpenAiCompatible];

    pub fn label(self) -> &'static str {
        match self {
            Self::DeepSeek => "DeepSeek",
            Self::Ollama => "Ollama (local)",
            Self::LmStudio => "LM Studio (local)",
            Self::OpenAiCompatible => "Otro compatible con OpenAI",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::DeepSeek => "https://api.deepseek.com",
            Self::Ollama => "http://localhost:11434/v1",
            Self::LmStudio => "http://localhost:1234/v1",
            Self::OpenAiCompatible => "",
        }
    }

    /// Los locales no necesitan clave y los datos no salen del equipo.
    pub fn is_local(self) -> bool {
        matches!(self, Self::Ollama | Self::LmStudio)
    }

    /// Lo que sabemos que ofrece cada uno. Un servicio "compatible" puede no tener todo, asi que
    /// se declara lo minimo y cada funcion comprueba antes de usarlo.
    pub fn capabilities(self) -> Capabilities {
        match self {
            // https://api-docs.deepseek.com: JSON, herramientas y streaming; sin embeddings.
            Self::DeepSeek => Capabilities {
                chat: true,
                streaming: true,
                tool_calling: true,
                json_output: true,
                embeddings: false,
                vision: false,
                context_tokens: 1_048_576,
            },
            Self::Ollama | Self::LmStudio => Capabilities {
                chat: true,
                streaming: true,
                tool_calling: true,
                json_output: true,
                embeddings: true,
                vision: false,
                // Depende del modelo cargado; 8K es lo seguro para los pequenos.
                context_tokens: 8_192,
            },
            Self::OpenAiCompatible => Capabilities {
                chat: true,
                streaming: false,
                tool_calling: false,
                json_output: false,
                embeddings: false,
                vision: false,
                context_tokens: 8_192,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub chat: bool,
    pub streaming: bool,
    pub tool_calling: bool,
    pub json_output: bool,
    pub embeddings: bool,
    pub vision: bool,
    pub context_tokens: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    System,
    User,
    #[allow(dead_code)] // Historial de Ask (fase 1b).
    Assistant,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self { role: Role::System, content: content.into() }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self { role: Role::User, content: content.into() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    /// Pide un objeto JSON. Solo se envia si el proveedor lo admite.
    pub json: bool,
    pub max_tokens: u32,
    pub temperature: f32,
    /// Razonamiento extendido. Para clasificar y resumir no compensa: es mas lento y mas caro.
    pub reasoning: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    /// Parte de la entrada servida desde la cache de prefijos (DeepSeek la cobra mucho mas barata).
    pub cached_tokens: u64,
    pub completion_tokens: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChatResponse {
    pub content: String,
    pub usage: Usage,
    pub model: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelInfo {
    pub id: String,
    pub context_tokens: Option<u64>,
}

/// Resultado de "Probar conexion".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConnectionReport {
    pub models: Vec<ModelInfo>,
    /// Saldo de la cuenta, si el proveedor lo publica (DeepSeek: `/user/balance`).
    pub balance: Option<String>,
}

/// `kind`, `capabilities` y `embed` los usara la busqueda semantica (fase 3).
#[allow(dead_code)]
pub trait AiProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn capabilities(&self) -> Capabilities {
        self.kind().capabilities()
    }
    fn chat(&self, request: &ChatRequest) -> Result<ChatResponse, String>;
    fn embed(&self, model: &str, inputs: &[String]) -> Result<Vec<Vec<f32>>, String>;
    fn test_connection(&self) -> Result<ConnectionReport, String>;
}
