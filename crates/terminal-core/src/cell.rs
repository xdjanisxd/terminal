/// A terminal cell color independent of rendering APIs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CellColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb {
        red: u8,
        green: u8,
        blue: u8,
    },
}

/// Selects normal, bold, or faint text rendering.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TextIntensity {
    #[default]
    Normal,
    Bold,
    Faint,
}

/// Selects upright or italic text rendering.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ItalicStyle {
    #[default]
    Upright,
    Italic,
}

/// Selects the underline decoration style for a cell.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum UnderlineStyle {
    #[default]
    Disabled,
    /// Single straight underline (`SGR 4` or `SGR 4:1`).
    Enabled,
    /// Double straight underline (`SGR 4:2`).
    Double,
    /// Curly underline / undercurl (`SGR 4:3`).
    Curly,
    /// Dotted underline (`SGR 4:4`).
    Dotted,
    /// Dashed underline (`SGR 4:5`).
    Dashed,
}

impl UnderlineStyle {
    /// Returns `true` when any visible underline style is active.
    pub const fn is_enabled(self) -> bool {
        !matches!(self, Self::Disabled)
    }

    const fn to_bits(self) -> u16 {
        match self {
            Self::Disabled => 0,
            Self::Enabled => 1,
            Self::Double => 2,
            Self::Curly => 3,
            Self::Dotted => 4,
            Self::Dashed => 5,
        }
    }

    const fn from_bits(bits: u16) -> Self {
        match bits {
            1 => Self::Enabled,
            2 => Self::Double,
            3 => Self::Curly,
            4 => Self::Dotted,
            5 => Self::Dashed,
            _ => Self::Disabled,
        }
    }
}

/// Selects whether foreground and background are presented inversely.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InverseVideo {
    #[default]
    Disabled,
    Enabled,
}

const INTENSITY_MASK: u16 = 0b11;
const ITALIC_BIT: u16 = 1 << 2;
const UNDERLINE_SHIFT: u32 = 3;
const UNDERLINE_MASK: u16 = 0b111 << UNDERLINE_SHIFT;
const INVERSE_BIT: u16 = 1 << 6;
const CONCEALED_BIT: u16 = 1 << 7;
const STRIKETHROUGH_BIT: u16 = 1 << 8;

/// Presentation attributes stored with a cell or held as current rendition.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub struct CellAttributes {
    foreground: CellColor,
    background: CellColor,
    underline_color: CellColor,
    flags: u16,
}

impl std::fmt::Debug for CellAttributes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CellAttributes")
            .field("foreground", &self.foreground)
            .field("background", &self.background)
            .field("underline_color", &self.underline_color)
            .field("intensity", &self.intensity())
            .field("italic", &self.italic())
            .field("underline", &self.underline())
            .field("inverse", &self.inverse())
            .field("concealed", &self.concealed())
            .field("strikethrough", &self.strikethrough())
            .finish()
    }
}

impl CellAttributes {
    /// Creates attributes with explicit colors and default text styles.
    pub const fn new(foreground: CellColor, background: CellColor) -> Self {
        Self {
            foreground,
            background,
            underline_color: CellColor::Default,
            flags: 0,
        }
    }

    pub const fn foreground(self) -> CellColor {
        self.foreground
    }

    pub const fn background(self) -> CellColor {
        self.background
    }

    pub const fn underline_color(self) -> CellColor {
        self.underline_color
    }

    pub const fn intensity(self) -> TextIntensity {
        match self.flags & INTENSITY_MASK {
            1 => TextIntensity::Bold,
            2 => TextIntensity::Faint,
            _ => TextIntensity::Normal,
        }
    }

    pub const fn italic(self) -> ItalicStyle {
        if self.flags & ITALIC_BIT != 0 {
            ItalicStyle::Italic
        } else {
            ItalicStyle::Upright
        }
    }

    pub const fn underline(self) -> UnderlineStyle {
        UnderlineStyle::from_bits((self.flags & UNDERLINE_MASK) >> UNDERLINE_SHIFT)
    }

    pub const fn inverse(self) -> InverseVideo {
        if self.flags & INVERSE_BIT != 0 {
            InverseVideo::Enabled
        } else {
            InverseVideo::Disabled
        }
    }

    pub const fn concealed(self) -> bool {
        self.flags & CONCEALED_BIT != 0
    }

    pub const fn strikethrough(self) -> bool {
        self.flags & STRIKETHROUGH_BIT != 0
    }

    pub(crate) fn set_concealed(&mut self, concealed: bool) {
        if concealed {
            self.flags |= CONCEALED_BIT;
        } else {
            self.flags &= !CONCEALED_BIT;
        }
    }

    pub(crate) fn set_strikethrough(&mut self, strikethrough: bool) {
        if strikethrough {
            self.flags |= STRIKETHROUGH_BIT;
        } else {
            self.flags &= !STRIKETHROUGH_BIT;
        }
    }

    pub(crate) fn set_foreground(&mut self, foreground: CellColor) {
        self.foreground = foreground;
    }

    pub(crate) fn set_background(&mut self, background: CellColor) {
        self.background = background;
    }

    pub(crate) fn set_underline_color(&mut self, underline_color: CellColor) {
        self.underline_color = underline_color;
    }

    pub(crate) fn set_intensity(&mut self, intensity: TextIntensity) {
        let bits = match intensity {
            TextIntensity::Normal => 0,
            TextIntensity::Bold => 1,
            TextIntensity::Faint => 2,
        };
        self.flags = (self.flags & !INTENSITY_MASK) | bits;
    }

    pub(crate) fn set_italic(&mut self, italic: ItalicStyle) {
        match italic {
            ItalicStyle::Italic => self.flags |= ITALIC_BIT,
            ItalicStyle::Upright => self.flags &= !ITALIC_BIT,
        }
    }

    pub(crate) fn set_underline(&mut self, underline: UnderlineStyle) {
        self.flags = (self.flags & !UNDERLINE_MASK) | (underline.to_bits() << UNDERLINE_SHIFT);
    }

    pub(crate) fn set_inverse(&mut self, inverse: InverseVideo) {
        match inverse {
            InverseVideo::Enabled => self.flags |= INVERSE_BIT,
            InverseVideo::Disabled => self.flags &= !INVERSE_BIT,
        }
    }
}

/// Describes how a cell occupies columns in a fixed terminal row.
///
/// A `WideLead` is valid only when immediately followed by one
/// `WideContinuation`; continuation cells carry no duplicated character or
/// rendition snapshot.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CellOccupancy {
    #[default]
    Single,
    WideLead,
    WideContinuation,
}

/// Maximum trailing grapheme scalars retained on one printable cell.
///
/// Input order is preserved, including positive-width ZWJ/flag/modifier
/// components. The legacy name is retained for API compatibility.
/// A further attachment returns a bounded semantic
/// error without changing the cell, cursor, or grid.
pub const MAX_COMBINING_MARKS: usize = 8;

/// Maximum scalars in a terminal grapheme, including its printable base.
pub const MAX_GRAPHEME_SCALARS: usize = MAX_COMBINING_MARKS + 1;

/// One fixed-grid terminal cell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cell {
    character: char,
    target_id: Option<u64>,
    attributes: CellAttributes,
    occupancy: CellOccupancy,
    has_printable_base: bool,
    // A two-column glyph temporarily occupying a one-column terminal. Keeping
    // this bit makes a later reflow lossless without orphaned wide pairs.
    narrow_wide: bool,
    combining_marks: [char; MAX_COMBINING_MARKS],
    combining_mark_count: u8,
}

impl Cell {
    /// Creates an ordinary single-column printable cell.
    pub const fn new(character: char, attributes: CellAttributes) -> Self {
        Self {
            character,
            target_id: None,
            attributes,
            occupancy: CellOccupancy::Single,
            has_printable_base: true,
            narrow_wide: false,
            combining_marks: ['\0'; MAX_COMBINING_MARKS],
            combining_mark_count: 0,
        }
    }

    /// A nonprinting erased cell carries only the current background color.
    pub(crate) fn blank(background: CellColor) -> Self {
        Self {
            attributes: CellAttributes::new(CellColor::Default, background),
            ..Self::default()
        }
    }

    pub const fn character(self) -> char {
        self.character
    }

    pub const fn target_id(self) -> Option<u64> {
        self.target_id
    }

    pub(crate) fn set_target_id(&mut self, target_id: Option<u64>) {
        self.target_id = target_id;
    }

    pub const fn attributes(&self) -> &CellAttributes {
        &self.attributes
    }

    pub const fn occupancy(self) -> CellOccupancy {
        self.occupancy
    }

    /// Returns trailing grapheme scalars in input order (including joiners and
    /// positive-width components). Kept for compatibility with combining callers.
    pub fn combining_marks(&self) -> &[char] {
        self.grapheme_tail()
    }

    /// Returns every scalar following the base in this cell's grapheme cluster.
    pub fn grapheme_tail(&self) -> &[char] {
        &self.combining_marks[..usize::from(self.combining_mark_count)]
    }

    pub(crate) fn has_printable_base(&self) -> bool {
        self.has_printable_base
    }

    pub(crate) fn with_grapheme_width(mut self, width: usize, columns: usize) -> Self {
        self.occupancy = if width == 2 && columns > 1 {
            CellOccupancy::WideLead
        } else {
            CellOccupancy::Single
        };
        self.narrow_wide = width == 2 && columns == 1;
        self
    }

    pub fn is_wide_lead(self) -> bool {
        self.occupancy == CellOccupancy::WideLead
    }

    pub fn is_wide_continuation(self) -> bool {
        self.occupancy == CellOccupancy::WideContinuation
    }

    pub(crate) fn reflow_width(self) -> usize {
        if self.is_wide_lead() || self.narrow_wide {
            2
        } else {
            1
        }
    }

    pub(crate) fn with_reflow_width(mut self, columns: usize) -> Self {
        if self.reflow_width() == 2 {
            self.narrow_wide = columns == 1;
            self.occupancy = if self.narrow_wide {
                CellOccupancy::Single
            } else {
                CellOccupancy::WideLead
            };
        }
        self
    }

    pub(crate) fn mark_narrow_wide(&mut self) {
        self.narrow_wide = true;
    }

    pub(crate) fn is_narrow_wide(self) -> bool {
        self.narrow_wide
    }

    pub(crate) const fn wide_lead(character: char, attributes: CellAttributes) -> Self {
        Self {
            character,
            target_id: None,
            attributes,
            occupancy: CellOccupancy::WideLead,
            has_printable_base: true,
            narrow_wide: false,
            combining_marks: ['\0'; MAX_COMBINING_MARKS],
            combining_mark_count: 0,
        }
    }

    pub(crate) fn wide_continuation() -> Self {
        Self {
            character: ' ',
            target_id: None,
            attributes: CellAttributes::default(),
            occupancy: CellOccupancy::WideContinuation,
            has_printable_base: false,
            narrow_wide: false,
            combining_marks: ['\0'; MAX_COMBINING_MARKS],
            combining_mark_count: 0,
        }
    }

    pub(crate) fn append_combining_mark(&mut self, character: char) -> Result<bool, ()> {
        if !self.has_printable_base || self.is_wide_continuation() {
            return Ok(false);
        }
        let index = usize::from(self.combining_mark_count);
        let Some(slot) = self.combining_marks.get_mut(index) else {
            return Err(());
        };
        *slot = character;
        self.combining_mark_count += 1;
        Ok(true)
    }
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            character: ' ',
            target_id: None,
            attributes: CellAttributes::default(),
            occupancy: CellOccupancy::Single,
            has_printable_base: false,
            narrow_wide: false,
            combining_marks: ['\0'; MAX_COMBINING_MARKS],
            combining_mark_count: 0,
        }
    }
}
