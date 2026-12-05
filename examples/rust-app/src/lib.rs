use nsh_base::theme;
use nsh_bluetooth::{AdapterState, Central};
use nsh_core::element::desktop::window;
use nsh_core::prelude::*;

#[native_module("rust-app/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

#[component]
pub fn App() -> impl IntoElement {
    window()
        .id("main")
        .content(|| screen(Central::platform_central()))
}

fn state_label(state: AdapterState) -> &'static str {
    match state {
        AdapterState::On => "on",
        AdapterState::PoweredOff => "powered_off",
        AdapterState::Resetting => "resetting",
        AdapterState::Unauthorized => "unauthorized",
        AdapterState::Unsupported => "unsupported",
        AdapterState::Unknown => "unknown",
    }
}

pub fn screen(central: Central) -> impl IntoElement {
    let status = signal("checking".to_owned());
    let owner = Owner::current();
    let refresh = {
        let central = central.clone();
        move || {
            let central = central.clone();
            owner.run(|| {
                let _ = spawn(async move {
                    let text = match central.state().await {
                        Ok(state) => format!("adapter={}", state_label(state)),
                        Err(error) => format!("failed {}", error.code()),
                    };
                    status.set(text);
                });
            });
        }
    };
    refresh();

    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_6()
        .bg(move || theme().background)
        .text_color(move || theme().foreground)
        .child(text("nsh-bluetooth"))
        .child(text(move || status.get()))
        .child(
            view()
                .test_id("refresh")
                .role(AccessibilityRole::Button)
                .label("Refresh")
                .on_press(refresh)
                .child(text("Refresh")),
        )
}
