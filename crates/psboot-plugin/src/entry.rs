//! A plugin's entry points, allocator and panic handler.
use crate::host::{HOST, host};
#[cfg(doc)]
use crate::set_host;
use crate::{Answer, FromPlugin, Hook, Plugin, call};
use alloc::format;
use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::Ordering;

/// A plugin's allocator: psboot's.
pub struct Alloc;

unsafe impl GlobalAlloc for Alloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if HOST.load(Ordering::Acquire).is_null() {
            return core::ptr::null_mut();
        }
        unsafe { (host().alloc)(l.size(), l.align()) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { (host().free)(p, l.size(), l.align()) }
    }
}

/// A plugin's panic: psboot logs it and ends.
pub fn panicked(i: &core::panic::PanicInfo) -> ! {
    // psboot ends on it; with no host there is no one to tell.
    if !HOST.load(Ordering::Acquire).is_null() {
        call(&FromPlugin::Panic(format!("{i}")));
    }
    loop {
        core::hint::spin_loop()
    }
}

/// The plugin's entry points for `$p`, a static [`Plugin`]; its allocator and panic handler.
#[macro_export]
macro_rules! plugin {
    ($p:expr) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn psboot_plugin_start(h: *const $crate::Host) -> u32 {
            unsafe { $crate::set_host(h) };
            $crate::VERSION
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn psboot_plugin_hook(p: *const u8, n: usize, len: *mut usize) -> *mut u8 {
            unsafe { $crate::hook(&$p, core::slice::from_raw_parts(p, n), len) }
        }

        #[cfg(not(test))]
        #[global_allocator]
        static ALLOC: $crate::Alloc = $crate::Alloc;

        #[cfg(not(test))]
        #[panic_handler]
        fn panic(i: &core::panic::PanicInfo) -> ! {
            $crate::panicked(i)
        }
    };
}

/// A [`Hook`] line for `p`; its [`Answer`], allocated by psboot, its length in `len`.
///
/// # Safety
/// `len` is writable; [`set_host`] was called.
pub unsafe fn hook(p: &dyn Plugin, line: &[u8], len: *mut usize) -> *mut u8 {
    let answer = match core::str::from_utf8(line).ok().and_then(Hook::parse) {
        Some(h) => h.call(p).line(),
        None => Answer::Done.line(),
    };
    let out = unsafe { (host().alloc)(answer.len(), 1) };
    if !out.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(answer.as_ptr(), out, answer.len());
            *len = answer.len();
        }
    }
    out
}
