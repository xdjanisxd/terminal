use std::sync::Arc;

/// Immutable decoded pixels for a static Kitty graphics image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GraphicsImage {
    pub width: u32,
    pub height: u32,
    /// Unpremultiplied, row-major RGBA8 pixels.
    pub rgba: Arc<[u8]>,
}

/// One image placement in active-screen cell coordinates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GraphicsPlacement {
    pub image: Arc<GraphicsImage>,
    pub column: u32,
    pub row: i32,
    /// Pixel offsets within the placement's cell rectangle.
    pub pixel_offset_x: u32,
    pub pixel_offset_y: u32,
    pub columns: u32,
    pub rows: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct GraphicsPlacementSpec {
    pub column: u32,
    pub row: u32,
    pub columns: u32,
    pub rows: u32,
    pub pixel_offset_x: u32,
    pub pixel_offset_y: u32,
}
