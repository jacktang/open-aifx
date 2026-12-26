//! Exit codes are part of the CLI contract: never renumber them.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Code {
    Ok = 0,
    Failure = 1,
    Usage = 2,
    Config = 3,
    NotFound = 4,
    Conflict = 5,
    Auth = 6,
    Unavailable = 7,
    ToolError = 8,
    Protocol = 9,
    Interrupted = 130,
}

impl Code {
    /// Stable identifier used in `--json` error output.
    pub fn name(self) -> &'static str {
        match self {
            Code::Ok => "ok",
            Code::Failure => "failure",
            Code::Usage => "usage",
            Code::Config => "config",
            Code::NotFound => "not_found",
            Code::Conflict => "conflict",
            Code::Auth => "auth",
            Code::Unavailable => "unavailable",
            Code::ToolError => "tool_error",
            Code::Protocol => "protocol",
            Code::Interrupted => "interrupted",
        }
    }
}

#[derive(Debug)]
pub struct Error {
    pub code: Code,
    pub message: String,
}

impl Error {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Error {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::Code;

    #[test]
    fn numbers_are_stable() {
        let all = [
            (Code::Ok, 0),
            (Code::Failure, 1),
            (Code::Usage, 2),
            (Code::Config, 3),
            (Code::NotFound, 4),
            (Code::Conflict, 5),
            (Code::Auth, 6),
            (Code::Unavailable, 7),
            (Code::ToolError, 8),
            (Code::Protocol, 9),
            (Code::Interrupted, 130),
        ];
        for (code, number) in all {
            assert_eq!(code as u8, number, "{}", code.name());
        }
    }
}
