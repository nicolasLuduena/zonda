use zonda_doc::DocError;

/// Structured protocol errors returned by `zonda-proto` validation and bounded JSON decoding.
#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("protocol payload exceeds maximum allowed size ({actual} bytes > {max} bytes)")]
    PayloadTooLarge { actual: usize, max: usize },

    #[error("protocol JSON nesting depth exceeds maximum allowed depth of {max_depth}")]
    NestingTooDeep { max_depth: usize },

    #[error("transaction contains {actual} commands, exceeding maximum allowed {max}")]
    TooManyCommands { actual: usize, max: usize },

    #[error("transaction must contain at least one command")]
    EmptyTransaction,

    #[error("invalid protocol field `{field}`: {reason}")]
    InvalidField {
        field: &'static str,
        reason: &'static str,
    },

    #[error("invalid UTF-8 in protocol payload: {source}")]
    InvalidUtf8 { source: std::str::Utf8Error },

    #[error("malformed protocol JSON: {source}")]
    MalformedJson { source: serde_json::Error },

    #[error(transparent)]
    Doc(#[from] DocError),
}
