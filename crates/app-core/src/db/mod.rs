//! Notes, reminders and settings: the [`DBManager`] surface (from
//! `app-surface`) and its local libSQL implementation.

mod local;
mod sync;

pub use app_surface::db::*;
pub use local::LocalDBManager;
