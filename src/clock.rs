#[cfg(not(target_family = "wasm"))]
pub(crate) use tokio::time::sleep;

#[cfg(target_family = "wasm")]
pub(crate) use web::sleep;

#[cfg(target_family = "wasm")]
mod web {
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use std::time::Duration;

    use tokio::sync::oneshot;
    use wasm_bindgen::{JsCast, closure::Closure, prelude::*};

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name = "setTimeout")]
        fn set_timeout(handler: &js_sys::Function, millis: i32) -> JsValue;

        #[wasm_bindgen(js_name = "clearTimeout")]
        fn clear_timeout(timer: &JsValue);
    }

    pub(crate) struct Sleep {
        timer: JsValue,
        fired: oneshot::Receiver<()>,
        _handler: Closure<dyn FnMut()>,
    }

    // SAFETY: wasm32 runs all Rust and JS on one thread; the timer never crosses to another.
    unsafe impl Send for Sleep {}

    pub(crate) fn sleep(duration: Duration) -> Sleep {
        let (fire, fired) = oneshot::channel();
        let mut fire = Some(fire);
        let handler: Closure<dyn FnMut()> = Closure::own_aborting(move || {
            if let Some(fire) = fire.take() {
                let _ = fire.send(());
            }
        });
        let function: js_sys::Function = handler.as_js_value().clone().unchecked_into();
        let millis = i32::try_from(duration.as_millis()).unwrap_or(i32::MAX);
        Sleep {
            timer: set_timeout(&function, millis),
            fired,
            _handler: handler,
        }
    }

    impl Future for Sleep {
        type Output = ();

        fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
            Pin::new(&mut self.fired).poll(context).map(|_| ())
        }
    }

    impl Drop for Sleep {
        fn drop(&mut self) {
            clear_timeout(&self.timer);
        }
    }
}
