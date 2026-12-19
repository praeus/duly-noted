//! Notes, reminders and settings: the [`DBManager`] surface (from
//! `app-surface`) and its local libSQL implementation.

mod local;

pub use app_surface::db::*;
pub use local::LocalDBManager;
