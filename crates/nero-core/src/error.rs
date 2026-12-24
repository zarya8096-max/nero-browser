use thiserror::Error;

pub type Result<T> = std::result::Result<T, NeroError>;

#[derive(Debug, Error)]
pub enum NeroError {
    #[error("tab not found: {0}")]
    TabNotFound(String),

    #[error("context not found: {0}")]
    ContextNotFound(String),

    #[error("node not found: {0}")]
    NodeNotFound(u32),

    #[error("element ref not found: {0}")]
    RefNotFound(String),

    #[error("invalid selector: {0}")]
    InvalidSelector(String),

    #[error("invalid url: {0}")]
    InvalidUrl(String),

    #[error("network error: {0}")]
    Network(String),

    #[error("blocked by security policy: {0}")]
    Blocked(String),

    #[error("javascript error: {0}")]
    JavaScript(String),

    #[error("compression error: {0}")]
    Compression(String),

    #[error("serialization error: {0}")]
    Serialization(String),

    #[error("memory budget exceeded: {0}")]
    MemoryBudgetExceeded(String),

    #[error("cdp error ({code}): {message}")]
    Cdp { code: i32, message: String },

    #[error("bridge error: {0}")]
    Bridge(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
