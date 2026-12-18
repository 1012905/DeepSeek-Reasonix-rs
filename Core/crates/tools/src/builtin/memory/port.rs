#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryRecord {
    pub id: String,
    pub revision: i64,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub name: String,
    pub title: String,
    pub description: String,
    pub fact_type: String,
    pub scope: String,
    pub activation: String,
    pub volatility: String,
    pub subject_key: String,
    pub expires_at: Option<String>,
    pub last_verified_at: Option<String>,
    pub keywords: String,
    pub galaxy: String,
    pub importance: i64,
    pub strength: f64,
    pub last_used_at: Option<String>,
    pub uses: i64,
    pub reviewed_at: Option<String>,
    pub retention_state: String,
    pub reference: String,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemorySearchRequest {
    pub query: String,
    pub fact_type: Option<String>,
    pub scope: Option<String>,
    pub limit: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemorySearchResponse {
    pub text: String,
    pub unreadable: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryListRequest {
    pub fact_type: Option<String>,
    pub scope: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryListResponse {
    pub memories: Vec<MemoryRecord>,
    pub unreadable: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MemoryExpiry {
    #[default]
    Preserve,
    Clear,
    At(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemorySaveRequest {
    pub id: String,
    pub expected_revision: i64,
    pub name: String,
    pub title: String,
    pub description: String,
    pub fact_type: String,
    pub scope: String,
    pub activation: String,
    pub volatility: String,
    pub subject_key: String,
    pub expires_at: MemoryExpiry,
    pub verified: bool,
    pub keywords: String,
    pub galaxy: String,
    pub importance: i64,
    pub body: String,
    pub require_create: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemorySaveResult {
    pub id: String,
    pub revision: i64,
    pub scope: String,
    pub reference: String,
    pub memory: MemoryRecord,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryArchiveOutcome {
    pub archived: bool,
}

pub trait MemoryStore: Send + Sync {
    fn project_store_available(&self) -> bool;
    fn slug(&self, value: &str) -> String;
    fn search(
        &self,
        request: MemorySearchRequest,
    ) -> Result<MemorySearchResponse, Box<dyn std::error::Error + Send + Sync>>;
    fn read_and_record_use(
        &self,
        reference: &str,
    ) -> Result<Option<MemoryRecord>, Box<dyn std::error::Error + Send + Sync>>;
    fn read(
        &self,
        reference: &str,
    ) -> Result<Option<MemoryRecord>, Box<dyn std::error::Error + Send + Sync>>;
    fn list(
        &self,
        request: MemoryListRequest,
    ) -> Result<MemoryListResponse, Box<dyn std::error::Error + Send + Sync>>;
    fn save(
        &self,
        request: MemorySaveRequest,
    ) -> Result<MemorySaveResult, Box<dyn std::error::Error + Send + Sync>>;
    fn archive(
        &self,
        reference: &str,
    ) -> Result<MemoryArchiveOutcome, Box<dyn std::error::Error + Send + Sync>>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryToolError {
    InvalidArguments(String),
    OperationRequired,
    UnknownOperation(String),
    InvalidType,
    InvalidScope,
    QueryRequired,
    NotFound(String),
    DescriptionAndBodyRequired,
    InvalidActivation,
    InvalidVolatility,
    InvalidExpiry,
    NameRequired,
    StoreUnavailable,
}

impl std::fmt::Display for MemoryToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidArguments(message) => write!(f, "invalid arguments: {message}"),
            Self::OperationRequired => f.write_str("operation is required"),
            Self::UnknownOperation(operation) => {
                write!(f, "unknown operation {}", go_quote(operation))
            }
            Self::InvalidType => {
                f.write_str("type must be one of user, feedback, project, reference")
            }
            Self::InvalidScope => f.write_str("scope must be one of project, global"),
            Self::QueryRequired => f.write_str("query is required"),
            Self::NotFound(name) => write!(f, "memory {} not found", go_quote(name)),
            Self::DescriptionAndBodyRequired => f.write_str("description and body are required"),
            Self::InvalidActivation => f.write_str("activation must be one of relevant, pinned"),
            Self::InvalidVolatility => {
                f.write_str("volatility must be one of evergreen, stable, volatile")
            }
            Self::InvalidExpiry => {
                f.write_str("expires_at must be RFC3339, YYYY-MM-DD, or \"never\"")
            }
            Self::NameRequired => f.write_str("name is required"),
            Self::StoreUnavailable => f.write_str("memory store is unavailable"),
        }
    }
}

impl std::error::Error for MemoryToolError {}

pub(crate) fn go_quote(value: &str) -> String {
    let debug = format!("{value:?}");
    let mut out = String::with_capacity(debug.len());
    let mut chars = debug.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('0') => out.push_str("\\x00"),
            Some('u') if chars.next() == Some('{') => {
                let mut digits = String::new();
                for digit in chars.by_ref() {
                    if digit == '}' {
                        break;
                    }
                    digits.push(digit);
                }
                let code = u32::from_str_radix(&digits, 16).unwrap_or(0);
                match code {
                    0x07 => out.push_str("\\a"),
                    0x08 => out.push_str("\\b"),
                    0x0b => out.push_str("\\v"),
                    0x0c => out.push_str("\\f"),
                    0x00..=0x1f | 0x7f => out.push_str(&format!("\\x{code:02x}")),
                    0x00..=0xffff => out.push_str(&format!("\\u{code:04x}")),
                    _ => out.push_str(&format!("\\U{code:08x}")),
                }
            }
            Some(escaped) => {
                out.push('\\');
                out.push(escaped);
            }
            None => out.push('\\'),
        }
    }
    out
}

pub(crate) struct UnavailableMemoryStore;

impl MemoryStore for UnavailableMemoryStore {
    fn project_store_available(&self) -> bool {
        false
    }

    fn slug(&self, value: &str) -> String {
        value.trim().to_owned()
    }

    fn search(
        &self,
        _request: MemorySearchRequest,
    ) -> Result<MemorySearchResponse, Box<dyn std::error::Error + Send + Sync>> {
        Err(Box::new(MemoryToolError::StoreUnavailable))
    }

    fn read_and_record_use(
        &self,
        _reference: &str,
    ) -> Result<Option<MemoryRecord>, Box<dyn std::error::Error + Send + Sync>> {
        Err(Box::new(MemoryToolError::StoreUnavailable))
    }

    fn read(
        &self,
        _reference: &str,
    ) -> Result<Option<MemoryRecord>, Box<dyn std::error::Error + Send + Sync>> {
        Ok(None)
    }

    fn list(
        &self,
        _request: MemoryListRequest,
    ) -> Result<MemoryListResponse, Box<dyn std::error::Error + Send + Sync>> {
        Err(Box::new(MemoryToolError::StoreUnavailable))
    }

    fn save(
        &self,
        _request: MemorySaveRequest,
    ) -> Result<MemorySaveResult, Box<dyn std::error::Error + Send + Sync>> {
        Err(Box::new(MemoryToolError::StoreUnavailable))
    }

    fn archive(
        &self,
        _reference: &str,
    ) -> Result<MemoryArchiveOutcome, Box<dyn std::error::Error + Send + Sync>> {
        Err(Box::new(MemoryToolError::StoreUnavailable))
    }
}
