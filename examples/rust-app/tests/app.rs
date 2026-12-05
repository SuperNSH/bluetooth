use std::sync::OnceLock;
use std::time::SystemTime;

use nsh_bluetooth::{AdapterState, Central, FakeBackend};
use nsh_core::prelude::*;
use nsh_engine::{Clock, EngineConfig, Root};
use nsh_testing::Headless;

static FAKE: OnceLock<FakeBackend> = OnceLock::new();

fn fake() -> FakeBackend {
    FAKE.get_or_init(FakeBackend::new).clone()
}

#[component]
pub fn TestApp() -> impl IntoElement {
    rust_app::screen(Central::new(fake()))
}

#[test]
fn adapter_state_renders_and_refreshes_with_fake_backend() -> Result<(), String> {
    let backend = fake();
    backend.set_adapter_state(AdapterState::On);

    let config = EngineConfig {
        clock: Clock::manual(SystemTime::UNIX_EPOCH),
        ..EngineConfig::new(Root::of::<TestApp>())
    };
    let mut app = Headless::start(config).map_err(|e| format!("the engine did not start: {e}"))?;
    app.wait_for("adapter=on")?;

    backend.set_adapter_state(AdapterState::PoweredOff);
    app.press("id:refresh").map_err(|e| e.to_string())?;
    app.wait_for("adapter=powered_off")?;
    Ok(())
}
