use crate::SETTINGS_FILENAME;
use crate::notice::Notice;
use serde::{Deserialize, Serialize};
use slack_morphism::errors::SlackClientError;
use slack_morphism::prelude::*;
use std::collections::HashMap;
use std::fmt::{Display, Formatter};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_store::StoreExt;

#[cfg(feature = "tracing")]
use tracing::{debug, error, instrument};

pub(crate) const SLACK_OAUTH_URL: &str = env!("SLACK_OAUTH_URL");

pub(crate) const NOT_CONNECTED: &str =
    "Slack isn't connected. Choose Add to Slack in the tray menu.";
const SIGN_IN_EXPIRED: &str =
    "Slack sign-in no longer works. Choose Add to Slack in the tray menu.";
const UPDATE_FAILED: &str = "Couldn't update your Slack status.";

/// Used when Slack rate-limits us without saying for how long.
const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(30);

/// Slack must not be called again before this time.
static RATE_LIMITED_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

fn rate_limit_notice(wait: Duration) -> Notice {
    // Round up, so waiting the stated time is always enough.
    let seconds = wait.as_millis().div_ceil(1000);
    Notice::warning(format!(
        "Slack is limiting status updates. Try again in {seconds} s."
    ))
}

/// What to tell the user about a failed Slack call.
fn notice_for(error: &SlackClientError) -> Notice {
    let message = match error {
        SlackClientError::RateLimitError(e) => {
            return rate_limit_notice(e.retry_after.unwrap_or(DEFAULT_RETRY_AFTER));
        }
        SlackClientError::ApiError(e) => match e.code.as_str() {
            "invalid_auth" | "not_authed" | "token_revoked" | "token_expired"
            | "account_inactive" | "missing_scope" => SIGN_IN_EXPIRED,
            "profile_status_set_failed_not_valid_emoji" => {
                "Slack doesn't have the emoji set for this color. Change it in settings.json."
            }
            _ => UPDATE_FAILED,
        },
        SlackClientError::HttpProtocolError(_) | SlackClientError::SystemError(_) => {
            return Notice::warning("Couldn't reach Slack. Check your internet connection.");
        }
        _ => UPDATE_FAILED,
    };
    Notice::error(message)
}

#[cfg_attr(feature = "tracing", instrument(skip_all))]
pub(crate) async fn status_set(
    profile: SlackUserProfile,
    user_token: SlackApiTokenValue,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    #[cfg(feature = "tracing")]
    debug!(
        "status_text: {:?}, status_emoji: {:?}",
        profile.status_text, profile.status_emoji
    );

    let client = SlackClient::new(SlackClientHyperConnector::new()?);
    let user_token = SlackApiToken::new(user_token);

    match client
        .run_in_session(&user_token, |session| {
            let profile_clone = profile.clone();
            async move {
                let status_request = SlackApiUsersProfileSetRequest::new(profile_clone);
                session.users_profile_set(&status_request).await
            }
        })
        .await
    {
        Ok(_something) => Ok(()),
        Err(e) => {
            #[cfg(feature = "tracing")]
            error!("Error setting status: {:#?}", e);
            Err(Box::new(e))
        }
    }
}

fn validate_user_token(token: &SlackApiTokenValue) -> bool {
    token.0.starts_with("xoxp-")
}

#[cfg_attr(
    feature = "tracing",
    instrument(
        skip_all,
        fields(status_text = ?profile.status_text, emoji = ?profile.status_emoji)
    )
)]
pub(crate) async fn slack_set_profile(
    profile: SlackUserProfile,
    tokens: SlackApiTokens,
) -> Result<(), Notice> {
    #[cfg(feature = "tracing")]
    debug!(
        "Attempting Slack profile update: status_text={:?}, status_emoji={:?}",
        profile.status_text, profile.status_emoji
    );

    let limited_until = *RATE_LIMITED_UNTIL
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(wait) = limited_until.and_then(|t| t.checked_duration_since(Instant::now())) {
        return Err(rate_limit_notice(wait));
    }

    if let Some(token) = tokens.user_token {
        if !validate_user_token(&token) {
            #[cfg(feature = "tracing")]
            error!("user_token is not a valid user token");
            return Err(Notice::error(SIGN_IN_EXPIRED));
        }
        #[cfg(feature = "tracing")]
        debug!("Valid user token detected, dispatching Slack status update");
        let task = tauri::async_runtime::spawn(async move { status_set(profile, token).await });
        match task.await {
            Ok(Ok(())) => {
                #[cfg(feature = "tracing")]
                debug!("Slack status update task completed successfully");
                Ok(())
            }
            Ok(Err(e)) => {
                let Some(e) = e.downcast_ref::<SlackClientError>() else {
                    return Err(Notice::error(UPDATE_FAILED));
                };
                if let SlackClientError::RateLimitError(limit) = e {
                    let wait = limit.retry_after.unwrap_or(DEFAULT_RETRY_AFTER);
                    *RATE_LIMITED_UNTIL
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now() + wait);
                }
                Err(notice_for(e))
            }
            Err(e) => {
                crate::logging::error!("Slack status update task failed: {e}");
                Err(Notice::error(UPDATE_FAILED))
            }
        }
    } else {
        #[cfg(feature = "tracing")]
        tracing::warn!("user_token not found; skipping Slack status update");
        Err(Notice::warning(NOT_CONNECTED))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct SlackApiTokens {
    #[serde(default)]
    pub user_token: Option<SlackApiTokenValue>,
    #[serde(default)]
    pub bot_token: Option<SlackApiTokenValue>,
}

impl SlackApiTokens {
    pub(crate) fn new(
        user_token: Option<SlackApiTokenValue>,
        bot_token: Option<SlackApiTokenValue>,
    ) -> Self {
        SlackApiTokens {
            user_token,
            bot_token,
        }
    }
    pub(crate) fn user_token(&self) -> Option<SlackApiToken> {
        self.user_token
            .as_ref()
            .map(|token| SlackApiToken::new(token.clone()))
    }
    pub(crate) fn bot_token(&self) -> Option<SlackApiToken> {
        self.bot_token
            .as_ref()
            .map(|token| SlackApiToken::new(token.clone()))
    }
    pub(crate) fn has_any(&self) -> bool {
        self.user_token.is_some() || self.bot_token.is_some()
    }
}

impl TryFrom<serde_json::Value> for SlackApiTokens {
    type Error = serde_json::Error;

    fn try_from(value: serde_json::Value) -> Result<Self, Self::Error> {
        let user_token = value
            .get("user_token")
            .and_then(|v| v.as_str())
            .map(std::convert::Into::into);
        let bot_token = value
            .get("bot_token")
            .and_then(|v| v.as_str())
            .map(std::convert::Into::into);
        Ok(SlackApiTokens::new(user_token, bot_token))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub(crate) struct SlackProfileMapEntry {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub emoji: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct SlackSettings {
    #[serde(default, rename = "slack_tokens")]
    pub slack_tokens: SlackApiTokens,
    #[serde(default, rename = "slack_status_map")]
    pub slack_status_map: HashMap<String, SlackProfileMapEntry>,
}

impl SlackSettings {
    pub(crate) const TOKENS_KEY: &str = "slack_tokens";
    pub(crate) const STATUS_MAP_KEY: &str = "slack_status_map";

    pub(crate) fn defaults() -> Self {
        Self {
            slack_tokens: SlackApiTokens::default(),
            slack_status_map: Self::default_status_map(),
        }
    }

    pub(crate) fn default_status_map() -> HashMap<String, SlackProfileMapEntry> {
        HashMap::from([
            (
                "red".to_string(),
                SlackProfileMapEntry {
                    status: Some("Busy".to_string()),
                    emoji: Some(":no_entry:".to_string()),
                },
            ),
            (
                "green".to_string(),
                SlackProfileMapEntry {
                    status: Some("Available".to_string()),
                    emoji: None,
                },
            ),
            (
                "yellow".to_string(),
                SlackProfileMapEntry {
                    status: Some("Away".to_string()),
                    emoji: Some(":warning:".to_string()),
                },
            ),
            (
                "blue".to_string(),
                SlackProfileMapEntry {
                    status: Some("In a meeting".to_string()),
                    emoji: Some(":blueberries:".to_string()),
                },
            ),
            (
                "cyan".to_string(),
                SlackProfileMapEntry {
                    status: Some("Focus time".to_string()),
                    emoji: Some(":raccoon:".to_string()),
                },
            ),
            (
                "white".to_string(),
                SlackProfileMapEntry {
                    status: Some("Online".to_string()),
                    emoji: None,
                },
            ),
            (
                "magenta".to_string(),
                SlackProfileMapEntry {
                    status: Some("On a call".to_string()),
                    emoji: Some(":phone:".to_string()),
                },
            ),
        ])
    }

    fn parse_tokens(value: serde_json::Value) -> Option<SlackApiTokens> {
        serde_json::from_value::<SlackApiTokens>(value.clone())
            .ok()
            .or_else(move || {
                let object = value.as_object()?;
                let user_token = object
                    .get("user_token")
                    .and_then(serde_json::Value::as_str)
                    .map(|token| SlackApiTokenValue(token.to_string()));
                let bot_token = object
                    .get("bot_token")
                    .and_then(serde_json::Value::as_str)
                    .map(|token| SlackApiTokenValue(token.to_string()));
                Some(SlackApiTokens::new(user_token, bot_token))
            })
    }

    pub(crate) fn load(app: &AppHandle) -> Result<Self, String> {
        let store_path = resolve_store_path(app)?;
        if !store_path.exists() {
            return Ok(Self::defaults());
        }

        let store = app
            .get_store(store_path)
            .ok_or("Could not get store".to_string())?;
        store
            .reload()
            .map_err(|e| format!("Reload store failed: {e}"))?;

        let slack_tokens = store
            .get(Self::TOKENS_KEY)
            .and_then(Self::parse_tokens)
            .unwrap_or_default();

        let slack_status_map = store
            .get(Self::STATUS_MAP_KEY)
            .and_then(|value| {
                serde_json::from_value::<HashMap<String, SlackProfileMapEntry>>(value).ok()
            })
            .unwrap_or_default();

        Ok(Self {
            slack_tokens,
            slack_status_map,
        })
    }

    pub(crate) fn warn_missing_tokens() {
        eprintln!(
            "Warning: Slack is enabled, but no Slack tokens were found in settings.json. Use the Add to Slack action from the tray menu to install the companion Slack app and finish setup."
        );
    }

    /// The Slack profile mapped to `color`, or `None` if the color has no mapping.
    pub(crate) fn profile_for_color(
        &self,
        color: &luxafor::SolidColor,
    ) -> Option<SlackUserProfile> {
        let entry = self.slack_status_map.get(&color.to_string())?;
        Some(Self::status_profile(
            entry.status.as_deref(),
            entry.emoji.as_deref(),
        ))
    }

    /// A Slack profile that clears both the status text and the status emoji.
    pub(crate) fn cleared_profile() -> SlackUserProfile {
        Self::status_profile(None, None)
    }

    /// Both fields are always sent: Slack keeps any field that is left out, so an
    /// empty string is what clears a previous text or emoji.
    fn status_profile(status: Option<&str>, emoji: Option<&str>) -> SlackUserProfile {
        SlackUserProfile::new()
            .with_status_text(status.unwrap_or_default().trim().to_string())
            .with_status_emoji(SlackEmoji(emoji.unwrap_or_default().trim().to_string()))
    }
}

#[allow(clippy::items_after_test_module)]
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use slack_morphism::errors::{SlackClientApiError, SlackRateLimitError};

    #[test]
    fn notices_leave_out_technical_details() {
        let api_error = |code: &str| {
            SlackClientError::ApiError(
                SlackClientApiError::new(code.into()).with_http_response_body("raw body".into()),
            )
        };
        assert_eq!(
            notice_for(&api_error("token_revoked")),
            Notice::error(SIGN_IN_EXPIRED)
        );
        assert_eq!(
            notice_for(&api_error("something_else")),
            Notice::error(UPDATE_FAILED)
        );
    }

    #[test]
    fn rate_limit_is_a_warning_with_the_wait_rounded_up() {
        let error = SlackClientError::RateLimitError(
            SlackRateLimitError::new().with_retry_after(Duration::from_millis(6_100)),
        );
        assert_eq!(
            notice_for(&error),
            Notice::warning("Slack is limiting status updates. Try again in 7 s.")
        );
    }
    use std::cell::{Cell, RefCell};
    use std::str::FromStr;

    #[test]
    fn deserializes_dummy_settings() {
        let input = json!({
            "slack_tokens": {
                "user_token": "xoxp-1234567890",
                "bot_token": "xoxb-0987654321"
            },
            "slack_status_map": {
                "red": {
                    "status": "On a call",
                    "emoji": ":red_circle:"
                },
                "green": {
                    "status": "Available",
                    "emoji": null
                },
                "blue": {}
            }
        });

        let settings: SlackSettings = serde_json::from_value(input).unwrap();

        assert!(settings.slack_tokens.has_any());
        assert_eq!(
            settings.slack_tokens.user_token.as_ref().unwrap().value(),
            "xoxp-1234567890"
        );
        assert_eq!(
            settings.slack_tokens.bot_token.as_ref().unwrap().value(),
            "xoxb-0987654321"
        );
        assert_eq!(
            settings
                .slack_status_map
                .get("red")
                .unwrap()
                .status
                .as_deref(),
            Some("On a call")
        );
        assert_eq!(settings.slack_status_map.get("green").unwrap().emoji, None);
        assert!(
            settings
                .slack_status_map
                .get("blue")
                .unwrap()
                .status
                .is_none()
        );
    }

    #[test]
    fn mapped_color_always_sends_both_status_fields() {
        let settings = SlackSettings::defaults();
        let green = luxafor::SolidColor::from_str("green").unwrap();

        let profile = settings.profile_for_color(&green).unwrap();

        assert_eq!(profile.status_text.as_deref(), Some("Available"));
        assert_eq!(profile.status_emoji, Some(SlackEmoji(String::new())));
    }

    #[test]
    fn unmapped_color_has_no_profile() {
        let settings = SlackSettings {
            slack_status_map: HashMap::new(),
            ..SlackSettings::defaults()
        };
        let red = luxafor::SolidColor::from_str("red").unwrap();

        assert!(settings.profile_for_color(&red).is_none());
    }

    #[test]
    fn cleared_profile_empties_both_status_fields() {
        let profile = SlackSettings::cleared_profile();

        assert_eq!(profile.status_text.as_deref(), Some(""));
        assert_eq!(profile.status_emoji, Some(SlackEmoji(String::new())));
    }

    #[test]
    fn empty_settings_are_allowed() {
        let settings: SlackSettings = serde_json::from_value(json!({})).unwrap();
        assert!(!settings.slack_tokens.has_any());
        assert!(settings.slack_status_map.is_empty());
    }

    #[test]
    fn replacing_stored_tokens_updates_active_store_and_saves() {
        struct TestStore {
            values: RefCell<HashMap<String, serde_json::Value>>,
            save_count: Cell<usize>,
        }

        impl SlackTokenStore for TestStore {
            fn set_value(&self, key: &str, value: serde_json::Value) {
                self.values.borrow_mut().insert(key.to_string(), value);
            }

            fn save_values(&self) -> Result<(), String> {
                self.save_count.set(self.save_count.get() + 1);
                Ok(())
            }
        }

        let store = TestStore {
            values: RefCell::new(HashMap::new()),
            save_count: Cell::new(0),
        };
        let status_map = json!({"red": {"status": "Busy", "emoji": ":no_entry:"}});
        store.values.borrow_mut().insert(
            SlackSettings::STATUS_MAP_KEY.to_string(),
            status_map.clone(),
        );

        write_tokens(
            &store,
            SlackApiTokens::new(
                Some(SlackApiTokenValue("xoxp-workspace-1".to_string())),
                Some(SlackApiTokenValue("xoxb-workspace-1".to_string())),
            ),
        )
        .unwrap();
        write_tokens(
            &store,
            SlackApiTokens::new(
                Some(SlackApiTokenValue("xoxp-workspace-2".to_string())),
                Some(SlackApiTokenValue("xoxb-workspace-2".to_string())),
            ),
        )
        .unwrap();

        let values = store.values.borrow();
        let cached_tokens: SlackApiTokens =
            serde_json::from_value(values.get(SlackSettings::TOKENS_KEY).unwrap().clone()).unwrap();
        assert_eq!(
            cached_tokens.user_token.unwrap().value(),
            "xoxp-workspace-2"
        );
        assert_eq!(values.get(SlackSettings::STATUS_MAP_KEY), Some(&status_map));
        assert_eq!(store.save_count.get(), 2);
    }
}

/// Resolves the path to the settings.json file in the app's config directory.
fn resolve_store_path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_config_dir()
        .map_err(|e| e.to_string())
        .map(|path| path.join(SETTINGS_FILENAME))
}

/// Stores the `SlackApiTokens` in the store (resolved settings.json).
pub(crate) fn store_tokens(app: &AppHandle, tokens: SlackApiTokens) -> Result<(), String> {
    let store_path = resolve_store_path(app)?;
    let store = app
        .get_store(store_path)
        .ok_or("Could not get store".to_string())?;
    write_tokens(store.as_ref(), tokens)
}

trait SlackTokenStore {
    fn set_value(&self, key: &str, value: serde_json::Value);
    fn save_values(&self) -> Result<(), String>;
}

impl<R: Runtime> SlackTokenStore for tauri_plugin_store::Store<R> {
    fn set_value(&self, key: &str, value: serde_json::Value) {
        self.set(key, value);
    }

    fn save_values(&self) -> Result<(), String> {
        self.save().map_err(|e| e.to_string())
    }
}

fn write_tokens(store: &impl SlackTokenStore, tokens: SlackApiTokens) -> Result<(), String> {
    store.set_value(
        SlackSettings::TOKENS_KEY,
        serde_json::to_value(tokens).map_err(|e| e.to_string())?,
    );
    store.save_values()
}

pub(crate) enum DeepLinkParseError {
    ParseError,
    DomainError,
    MissingUserToken,
    MissingBotToken,
    IncorrectQueryString,
    APITestFailed(String),
}

impl Display for DeepLinkParseError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        #[allow(clippy::enum_glob_use)]
        use DeepLinkParseError::*;

        let message = match *self {
            ParseError => "ParseError".to_string(),
            DomainError => "DomainError".to_string(),
            MissingUserToken => "MissingUserToken".to_string(),
            MissingBotToken => "MissingBotToken".to_string(),
            IncorrectQueryString => "IncorrectQueryString".to_string(),
            APITestFailed(ref msg) => format!("APITestFailed({msg})"),
        };

        f.write_fmt(format_args!("DeepLinkParseError::{message}"))
    }
}
async fn test_token<SC>(client: &SlackClient<SC>, token: &SlackApiToken) -> Result<(), String>
where
    SC: SlackClientHttpConnector + Send + Sync,
{
    match client
        .run_in_session(token, |s| async move {
            s.api_test(&SlackApiTestRequest::new()).await
        })
        .await
        .map_err(|e| e.to_string())
    {
        Ok(_) => Ok(()),
        Err(e) => Err(e),
    }
}
async fn test_api(tokens: &SlackApiTokens) -> Result<(), String> {
    let connector = SlackClientHyperConnector::new().unwrap();
    let client = SlackClient::new(connector);

    if let Some(user_token) = tokens.user_token() {
        test_token(&client, &user_token).await?;
    }
    if let Some(bot_token) = tokens.bot_token() {
        test_token(&client, &bot_token).await?;
    }

    Ok(())
}

pub(crate) async fn try_parse_deep_link(
    url: tauri::Url,
) -> Result<SlackApiTokens, DeepLinkParseError> {
    #[allow(clippy::enum_glob_use)]
    use DeepLinkParseError::*;

    if let Some(auth) = url.domain() {
        if auth != "auth" {
            return Err(DomainError);
        }
        let mut query_pairs = url.query_pairs();
        if let Some((key1, value1)) = query_pairs.next() {
            if key1 != "user_token" {
                Err(MissingUserToken)
            } else if let Some((key2, value2)) = query_pairs.next() {
                if key2 == "bot_token" {
                    let user_token = SlackApiToken::new(SlackApiTokenValue(value1.into()));
                    let bot_token = SlackApiToken::new(SlackApiTokenValue(value2.into()));
                    let tokens = SlackApiTokens::new(
                        Some(user_token.token_value),
                        Some(bot_token.token_value),
                    );
                    if let Err(e) = test_api(&tokens).await {
                        Err(APITestFailed(e))
                    } else {
                        Ok(tokens)
                    }
                } else {
                    Err(MissingBotToken)
                }
            } else {
                Err(IncorrectQueryString)
            }
        } else {
            Err(IncorrectQueryString)
        }
    } else {
        Err(ParseError)
    }
}
