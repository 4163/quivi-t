mod archive_pane;
mod archive_render;
mod archive_tree;
mod bitmap;
mod com_server;
mod icon_cache;
mod image_pane;
mod log;
mod media_loader;
mod registration;
mod theme;
mod thumb_server;

pub use log::log_event;
use registration::IMAGE_THUMBNAIL_CLSID;
pub use registration::{
    detect_svg_shell_handlers, has_foreign_progid_handlers, has_thumbnail,
    preserve_svg_handlers, register_for_extensions_with_host,
    register_for_extensions_with_host_verified, supports_extension, sync_image_thumbnail_overlay,
    unregister_for_extensions, IMAGE_PREVIEW_CLSID_TEXT, IMAGE_THUMBNAIL_CLSID_TEXT,
    PREVIEW_HANDLER_CATEGORY, PREVIEW_HANDLER_CLSID, PREVIEW_HANDLER_CLSID_TEXT,
    THUMBNAIL_CATEGORY,
};

pub fn run_server() -> Result<(), String> {
    com_server::run().map_err(|error| error.to_string())
}

pub fn run_thumbnail_server() -> Result<(), String> {
    thumb_server::run().map_err(|error| error.to_string())
}
