use std::fmt::{Display, Formatter};

/// A plain message the UI shows to the user. Technical details belong in the log.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Notice {
    level: Level,
    message: String,
}

/// Decides the color and duration of the message in the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Level {
    /// Something is broken and the user has to fix it.
    Error,
    /// Temporary or optional; nothing is broken in the app.
    #[cfg_attr(not(feature = "slack_sync"), allow(dead_code))]
    Warning,
}

impl Notice {
    pub(crate) fn error(message: impl Into<String>) -> Self {
        Self {
            level: Level::Error,
            message: message.into(),
        }
    }

    #[cfg(feature = "slack_sync")]
    pub(crate) fn warning(message: impl Into<String>) -> Self {
        Self {
            level: Level::Warning,
            message: message.into(),
        }
    }
}

impl Display for Notice {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_to_the_shape_the_ui_expects() {
        assert_eq!(
            serde_json::to_value(Notice::error("Oh no")).unwrap(),
            serde_json::json!({ "level": "error", "message": "Oh no" })
        );
    }
}
