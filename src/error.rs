use serde::Serialize;

/// Error reply to a JSON-RPC request.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
}

impl RpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(codes::INVALID_PARAMS, message)
    }

    /// Without details: they stay in the log.
    pub fn internal() -> Self {
        Self::new(codes::INTERNAL_ERROR, "Internal error")
    }
}

pub mod codes {
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const INTERNAL_ERROR: i32 = -32603;
    pub const ORIGIN_NOT_AUTHORIZED: i32 = -32000;
    pub const PRINTER_NOT_FOUND: i32 = -32001;
    pub const PDF_DECODE_FAILED: i32 = -32002;
    pub const PRINT_ENGINE_FAILED: i32 = -32003;
    pub const JOB_NOT_FOUND: i32 = -32004;
    pub const RATE_LIMITED: i32 = -32005;
}
