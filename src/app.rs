#![allow(clippy::wildcard_imports)]

use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos::*;

use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_namespace = ["window", "__TAURI__", "core"])]
    async fn invoke(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_namespace = ["window", "__TAURI__", "event"])]
    async fn listen(event: &str, handler: &Closure<dyn Fn(JsValue)>) -> Result<JsValue, JsValue>;
}

/// A message from the backend that is meant for the user.
#[derive(Clone, Deserialize)]
struct Notice {
    level: Level,
    message: String,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Level {
    /// Something is broken and the user has to fix it.
    Error,
    /// Temporary or optional; nothing is broken in the app.
    Warning,
}

impl Level {
    fn duration(self) -> Duration {
        match self {
            Self::Error => Duration::from_secs(6),
            Self::Warning => Duration::from_secs(3),
        }
    }

    fn class(self) -> &'static str {
        match self {
            Self::Error => "snackbar error",
            Self::Warning => "snackbar warning",
        }
    }
}

/// A short message at the bottom of the window that hides itself after a while.
/// Only for problems the user should know about; debug output belongs in the log.
#[derive(Clone, Copy)]
struct Snackbar {
    notice: RwSignal<Option<Notice>>,
    timer: StoredValue<Option<TimeoutHandle>>,
}

impl Snackbar {
    fn new() -> Self {
        Self {
            notice: RwSignal::new(None),
            timer: StoredValue::new(None),
        }
    }

    fn show(self, notice: Notice) {
        self.hide();
        let duration = notice.level.duration();
        self.notice.set(Some(notice));
        let timer = set_timeout_with_handle(move || self.notice.set(None), duration);
        self.timer.set_value(timer.ok());
    }

    fn hide(self) {
        if let Some(timer) = self.timer.try_update_value(Option::take).flatten() {
            timer.clear();
        }
        self.notice.set(None);
    }

    /// Shows `value` if it is a [`Notice`]. Anything else, such as an error from
    /// Tauri itself, isn't meant for the user and goes to the console.
    fn show_value(self, value: &JsValue) {
        match serde_wasm_bindgen::from_value(value.clone()) {
            Ok(notice) => self.show(notice),
            Err(_) => leptos::logging::error!("Unexpected error: {value:?}"),
        }
    }

    /// Shows notices the backend sends outside a command, such as a failed sign-in.
    fn listen_for_notices(self) {
        let handler = Closure::<dyn Fn(JsValue)>::new(move |event: JsValue| {
            if let Ok(payload) = js_sys::Reflect::get(&event, &"payload".into()) {
                self.show_value(&payload);
            }
        });
        spawn_local(async move {
            if let Err(e) = listen("notice", &handler).await {
                leptos::logging::error!("Could not listen for notices: {e:?}");
            }
            // The listener lives as long as the app.
            handler.forget();
        });
    }
}

#[derive(Deserialize, Serialize)]
struct ColorArgs<'a> {
    color: &'a str,
}

#[allow(clippy::unused_async)]
async fn invoke_set_color(color: String, snackbar: Snackbar) {
    let color1 = color.clone();
    let args = serde_wasm_bindgen::to_value(&ColorArgs { color: &color1 }).unwrap();
    spawn_local(async move {
        if let Err(e) = invoke("set_light_color", args).await {
            snackbar.show_value(&e);
        }
    });
}

#[component]
fn ColorButton(
    color: &'static str,
    selected_color: RwSignal<Option<String>>,
    snackbar: Snackbar,
) -> impl IntoView {
    let change_color_action = Action::new(move |input: &String| {
        selected_color.set(Some(input.clone()));
        snackbar.hide();
        invoke_set_color(input.clone(), snackbar)
    });

    view! {
        <button
        data-color={color}
        class=move || {
            if selected_color.get().as_ref().is_some_and(|c| c == color) {
                format!("selected {}", color.to_lowercase())
            } else {
                String::new()
            }
        }
        on:click=move |_| {
            change_color_action.dispatch(color.to_string());
        } >
            {color}
        </button>
    }
}

#[component]
pub fn App() -> impl IntoView {
    let selected_color = RwSignal::new(None::<String>);
    let snackbar = Snackbar::new();
    snackbar.listen_for_notices();
    view! {
        <main class="container">
            <ColorButton color="Red" selected_color snackbar/>
            <ColorButton color="Green" selected_color snackbar/>
            <ColorButton color="Blue" selected_color snackbar/>
            <ColorButton color="Yellow" selected_color snackbar/>
            <ColorButton color="Cyan" selected_color snackbar/>
            <ColorButton color="Magenta" selected_color snackbar/>
            <ColorButton color="White" selected_color snackbar/>
            <ColorButton color="Off" selected_color snackbar/>
        </main>
        <div class="snackbar-area" role="status">
            {move || snackbar.notice.get().map(|notice| view! {
                <button class=notice.level.class() title="Dismiss" on:click=move |_| snackbar.hide()>
                    {notice.message}
                </button>
            })}
        </div>
    }
}
