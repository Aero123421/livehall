use std::fmt;

/// Error returned when a scene description is invalid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneError(pub String);

impl SceneError {
    pub fn new(msg: impl Into<String>) -> Self {
        SceneError(msg.into())
    }
}

impl fmt::Display for SceneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid scene: {}", self.0)
    }
}

impl std::error::Error for SceneError {}

/// Return an error unless `cond` holds.
macro_rules! ensure {
    ($cond:expr, $($arg:tt)*) => {
        if $cond {
        } else {
            return Err($crate::error::SceneError::new(format!($($arg)*)));
        }
    };
}
pub(crate) use ensure;
