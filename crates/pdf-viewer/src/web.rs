//! What only a browser has: an address that says what to open, and a page around the viewer.

use std::cell::Cell;
use std::rc::Rc;

use js_sys::Uint8Array;
use js_sys::futures::JsFuture;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Event, PointerEvent, PointerEventInit, Response, Url, WheelEvent};

use crate::app::Viewer;

/// Opens the document that `?file=` of the page's address names, as pdf.js does. Like pdf.js's,
/// the viewer opens only those from where it is itself, as anyone can make a link to it.
pub fn open_from_address(s: &mut Viewer) {
    let Some((file, here)) = asked_for() else {
        return;
    };
    let path = file.pathname();
    let name = path.rsplit('/').next().unwrap_or_default();
    let name = js_sys::decode_uri_component(name).map_or_else(|_| name.to_owned(), String::from);
    let ours = file.origin() == here.origin();
    s.open_later(name, async move {
        if !ours {
            return Err("it’s from another site than the viewer".into());
        }
        fetch(&file.href()).await
    });
}

fn asked_for() -> Option<(Url, Url)> {
    let here = Url::new(&web_sys::window()?.location().href().ok()?).ok()?;
    let file = here.search_params().get("file").filter(|f| !f.is_empty())?;
    Some((Url::new_with_base(&file, &here.href()).ok()?, here))
}

async fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let failed = |e: JsValue| {
        let error = e.dyn_into::<js_sys::Error>();
        error.map_or_else(|_| "it didn’t load".into(), |e| String::from(e.message()))
    };
    let window = web_sys::window().ok_or("there’s no window")?;
    let response = JsFuture::from(window.fetch_with_str(url)).await;
    let response: Response = response.map_err(failed)?.unchecked_into();
    if !response.ok() {
        return Err(format!("the server answered {}", response.status()));
    }
    let bytes = JsFuture::from(response.array_buffer().map_err(failed)?).await;
    Ok(Uint8Array::new(&bytes.map_err(failed)?).to_vec())
}

/// Rune knows where the pointer is once it has moved, and forgets it when it leaves. In between it
/// ignores the wheel, which readers may turn without having moved the pointer first. So let the
/// wheel itself tell, if nothing else has.
pub fn find_pointer() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let is_known = Rc::new(Cell::new(false));
    let known = is_known.clone();
    let hear = Closure::<dyn Fn(Event)>::new(move |e: Event| match e.type_().as_str() {
        "pointermove" => known.set(true),
        "wheel" if !known.replace(true) => tell_pointer(e.unchecked_ref()),
        "wheel" => {}
        "blur" => known.set(false),
        // It leaves the page, rather than one thing on it for the next.
        _ if e.unchecked_ref::<PointerEvent>().related_target().is_none() => known.set(false),
        _ => {}
    });
    for name in ["pointermove", "pointerout", "blur", "wheel"] {
        let _ = window.add_event_listener_with_callback_and_bool(
            name,
            hear.as_ref().unchecked_ref(),
            true,
        );
    }
    // For as long as the page lives.
    hear.forget();
}

fn tell_pointer(e: &WheelEvent) {
    let init = PointerEventInit::new();
    init.set_bubbles(true);
    init.set_client_x(e.client_x());
    init.set_client_y(e.client_y());
    init.set_pointer_type("mouse");
    let moved = PointerEvent::new_with_event_init_dict("pointermove", &init);
    if let (Ok(moved), Some(target)) = (moved, e.target()) {
        let _ = target.dispatch_event(&moved);
    }
}

/// Whether the browser runs on a Mac, where scroll areas bounce.
pub fn is_mac() -> bool {
    web_sys::window()
        .and_then(|w| w.navigator().platform().ok())
        .is_some_and(|name| name.starts_with("Mac"))
}
