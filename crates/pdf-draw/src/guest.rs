//! What `rune::web::WasmWorker` calls: it has room made for a request, writes that there, has it
//! answered, and reads the reply.

use std::cell::RefCell;

use crate::Server;

#[derive(Default)]
struct State {
    server: Server,
    request: Vec<u8>,
    reply: Vec<u8>,
}

thread_local!(static STATE: RefCell<State> = RefCell::default());

#[unsafe(no_mangle)]
pub extern "C" fn rw_abi() -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn alloc_input(length: usize) -> *mut u8 {
    STATE.with_borrow_mut(|s| {
        // Free the last ones first, as they can be large.
        s.reply = Vec::new();
        s.request = vec![0; length];
        s.request.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn run(length: usize) -> usize {
    STATE.with_borrow_mut(|s| {
        let request = std::mem::take(&mut s.request);
        s.reply = s.server.answer(&request[..length.min(request.len())]);
        s.reply.len()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn out_ptr() -> *const u8 {
    STATE.with_borrow(|s| s.reply.as_ptr())
}
