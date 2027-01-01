//! The wallpaper as the shell programs paint it: nothing of their own. The window service draws it (two drifting colours), and where a program blits
//! [`PHOTO_ID`] it leaves the window open to it, in the part of the screen the blit covers. Included with `#[path = "../wallpaper.rs"] mod wallpaper;`.
pub const PHOTO_ID: u32 = metallium_window::proto::MAGIC_IMAGE;
/// The shape a blit of it is given (any that covers the place does).
pub const PHOTO_W: i32 = 540;
pub const PHOTO_H: i32 = 1170;
