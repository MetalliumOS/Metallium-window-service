//! The toolkit image: not a program that runs, but the painters of [`metallium_window::paint`] behind their table, which the program manager loads into every program
//! with windows. Push this package (`scripts/phone-push.sh uikit`) to give running systems a new look: apps started after it draw with it.
#![no_std]
#![no_main]

use metallium_window::paint::{Painter, BUILT_IN};

/// The table, first in the image (the linker script).
#[used]
#[link_section = ".uikit"]
static TABLE: Painter = BUILT_IN;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    metallium_programs::exit(0)
}
