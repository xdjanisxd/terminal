//! Palette presentation only; filtering, selection, and execution belong to the app.
use crate::{CellMetrics, RenderCell, RenderText, RenderTheme, Rgba, TerminalRenderData};
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Debug, Default)]
pub struct PalettePanel {
    pub title: &'static str,
    pub placeholder: &'static str,
    pub empty_message: &'static str,
    pub footer: &'static str,
    /// Optional accent cell columns, indexed by entry; missing entries have no accent.
    pub accent_columns: Vec<Option<usize>>,
    pub query: String,
    pub entries: Vec<String>,
    pub selected: usize,
}

pub(crate) struct PaletteDrawing {
    pub data: TerminalRenderData,
    pub rect: [u32; 4],
    pub metrics: CellMetrics,
    pub text_offset: [f32; 2],
    pub rectangles: Vec<([f32; 4], Rgba)>,
}

struct PaletteLayout {
    rect: [u32; 4],
    metrics: CellMetrics,
    first: usize,
    visible: usize,
    header: usize,
    footer: usize,
    padding: u32,
}

fn layout(
    panel: &PalettePanel,
    size: [u32; 2],
    content_top: u32,
    scale: f64,
    metrics: CellMetrics,
) -> Option<PaletteLayout> {
    let s = scale as f32;
    let metrics = metrics.with_vertical_padding((4.0 * s).round() as u32);
    let margin = ((16.0 * s).round() as u32)
        .min(size[0] / 8)
        .min(size[1].saturating_sub(content_top) / 8);
    let width = ((540.0 * s).round() as u32).min(size[0].saturating_sub(margin * 2));
    let padding = ((12.0 * s).round() as u32).min(width / 8);
    let available = size[1].saturating_sub(content_top + margin * 2);
    let rows = available.saturating_sub(padding * 2) / metrics.height();
    let columns = width.saturating_sub(padding * 2) / metrics.width();
    if rows == 0 || columns == 0 {
        return None;
    }
    let header = if rows >= 4 { 2 } else { 1 };
    let footer = usize::from(rows >= 4);
    let visible = (rows as usize - header - footer)
        .min(8)
        .min(panel.entries.len().max(1));
    let rows = visible + header + footer;
    let height = rows as u32 * metrics.height() + padding * 2;
    let rect = [(size[0] - width) / 2, content_top + margin, width, height];
    let first = panel
        .selected
        .saturating_sub(visible / 2)
        .min(panel.entries.len().saturating_sub(visible));
    Some(PaletteLayout {
        rect,
        metrics,
        first,
        visible,
        header,
        footer,
        padding,
    })
}

pub(crate) fn entry_at(
    panel: &PalettePanel,
    size: [u32; 2],
    content_top: u32,
    scale: f64,
    metrics: CellMetrics,
    position: [f64; 2],
) -> Option<usize> {
    let layout = layout(panel, size, content_top, scale, metrics)?;
    let [left, top, width, height] = layout.rect;
    let x = position[0];
    let y = position[1];
    if x < left as f64 || x >= (left + width) as f64 || y < top as f64 || y >= (top + height) as f64
    {
        return None;
    }
    let row = ((y - top as f64 - layout.padding as f64) / layout.metrics.height() as f64).floor()
        as usize;
    if row < layout.header || row >= layout.header + layout.visible {
        return None;
    }
    let entry = layout.first + row - layout.header;
    (entry < panel.entries.len()).then_some(entry)
}

/// Quiet the terminal behind the palette without adding a layer of alpha.
pub(crate) fn dim(data: &mut TerminalRenderData, theme: &RenderTheme) {
    fn tint(color: &mut Rgba, toward: Rgba) {
        for channel in 0..3 {
            color.0[channel] = color.0[channel] * 0.86 + toward.0[channel] * 0.14;
        }
    }
    tint(&mut data.surface_background, theme.background);
    for cell in &mut data.cells {
        tint(&mut cell.foreground, theme.background);
        tint(&mut cell.background, theme.background);
    }
    data.cursor = None;
    data.scrollbar = None;
}

pub(crate) fn drawing(
    panel: &PalettePanel,
    size: [u32; 2],
    content_top: u32,
    scale: f64,
    metrics: CellMetrics,
    theme: &RenderTheme,
    opacity: f32,
) -> Option<PaletteDrawing> {
    let layout = layout(panel, size, content_top, scale, metrics)?;
    Some(draw_panel(panel, layout, scale, theme, opacity))
}

pub(crate) fn hud_drawing(
    values: &[String; 8],
    size: [u32; 2],
    top: u32,
    scale: f64,
    metrics: CellMetrics,
    theme: &RenderTheme,
) -> Option<PaletteDrawing> {
    let padding = (8.0 * scale).round() as u32;
    let metrics = metrics.with_vertical_padding((2.0 * scale).round() as u32);
    let width = 28 * metrics.width() + 2 * padding;
    let height = 9 * metrics.height() + 2 * padding;
    if width + 2 * padding > size[0] || top + height + 2 * padding > size[1] {
        return None;
    }
    let labels = [
        "Renderer",
        "FPS",
        "Frame",
        "Glyphs",
        "Memory",
        "PTY in",
        "Panes",
        "Scrollback",
    ];
    let panel = PalettePanel {
        placeholder: "DEVELOPER HUD",
        entries: labels
            .iter()
            .zip(values)
            .map(|(label, value)| format!("{label:<12}{value:>16}"))
            .collect(),
        selected: labels.len(),
        ..Default::default()
    };
    let layout = PaletteLayout {
        rect: [size[0] - width - padding, top + padding, width, height],
        metrics,
        first: 0,
        visible: labels.len(),
        header: 1,
        footer: 0,
        padding,
    };
    Some(draw_panel(&panel, layout, scale, theme, 0.94))
}

fn draw_panel(
    panel: &PalettePanel,
    layout: PaletteLayout,
    scale: f64,
    theme: &RenderTheme,
    opacity: f32,
) -> PaletteDrawing {
    let s = scale as f32;
    let metrics = layout.metrics;
    let [_, _, width, height] = layout.rect;
    let padding = layout.padding;
    let header = layout.header;
    let visible = layout.visible;
    let first = layout.first;
    let columns = width.saturating_sub(padding * 2) / metrics.width();
    let rows = visible + header + layout.footer;

    // This is a local readability surface, not a whole-window opacity change.
    // At opacity 1 the existing opaque rendering path remains opaque.
    let mut background = theme.ui.background;
    background.0[3] = opacity.max(0.94);
    let mut rectangles = vec![([0.0, 0.0, width as f32, height as f32], background)];
    let mut border = theme.ui.border;
    border.0[3] *= 0.45;
    for edge in [
        [0.0, 0.0, width as f32, s],
        [0.0, height as f32 - s, width as f32, s],
        [0.0, 0.0, s, height as f32],
        [width as f32 - s, 0.0, s, height as f32],
    ] {
        rectangles.push((edge, border));
    }
    rectangles.push((
        [
            padding as f32,
            padding as f32 + metrics.height() as f32 * header as f32 - s,
            width.saturating_sub(padding * 2) as f32,
            s,
        ],
        border,
    ));
    let mut cells: Vec<RenderCell> = Vec::new();
    let mut line = |row: usize, text: &str, foreground: Rgba, accent: Option<usize>| {
        let mut column = 0;
        let capacity = columns as usize;
        let total: usize = text.chars().map(|c| c.width().unwrap_or(0)).sum();
        let limit = if total > capacity {
            capacity - 1
        } else {
            capacity
        };
        for character in text.chars().filter(|c| !c.is_control()) {
            let width = character.width().unwrap_or(0);
            if column + width > limit {
                break;
            }
            if width == 0 {
                if let Some(cell) = cells.last_mut().filter(|cell| cell.row == row) {
                    let text = format!("{}{character}", cell.text.as_str());
                    cell.text = RenderText::Combined(text);
                }
                continue;
            }
            cells.push(RenderCell {
                row,
                column,
                width,
                character,
                text: RenderText::Combined(character.to_string()),
                foreground: if accent == Some(column) {
                    theme.ui.accent
                } else {
                    foreground
                },
                background,
                underline: terminal_core::UnderlineStyle::Disabled,
                underline_color: foreground,
                bold: false,
                italic: false,
                concealed: false,
                strikethrough: false,
            });
            column += width;
        }
        if total > capacity {
            cells.push(RenderCell {
                row,
                column,
                width: 1,
                character: '…',
                text: RenderText::Combined("…".into()),
                foreground,
                background,
                underline: terminal_core::UnderlineStyle::Disabled,
                underline_color: foreground,
                bold: false,
                italic: false,
                concealed: false,
                strikethrough: false,
            });
        }
    };
    if header == 2 {
        line(0, panel.title, theme.ui.muted, None);
    }
    if panel.query.is_empty() {
        line(header - 1, panel.placeholder, theme.ui.muted, None);
    } else {
        // Keep the insertion end visible while typing a long query.
        let tail: String = panel.query.chars().rev().take(columns as usize).collect();
        let query: String = tail.chars().rev().collect();
        line(header - 1, &query, theme.ui.foreground, None);
    }
    if panel.entries.is_empty() && visible > 0 {
        line(header, panel.empty_message, theme.ui.muted, None);
    } else {
        for (index, entry) in panel.entries.iter().enumerate().skip(first).take(visible) {
            let row = header + index - first;
            let selected = index == panel.selected;
            if selected {
                let mut selection = theme.ui.selected_background;
                selection.0[3] = 0.88;
                rectangles.push((
                    [
                        (padding / 2) as f32,
                        padding as f32 + row as f32 * metrics.height() as f32,
                        width.saturating_sub(padding) as f32,
                        metrics.height() as f32,
                    ],
                    selection,
                ));
            }
            line(
                row,
                entry,
                if selected {
                    theme.ui.selected_foreground
                } else {
                    theme.ui.foreground
                },
                panel.accent_columns.get(index).copied().flatten(),
            );
        }
    }
    if layout.footer != 0 {
        line(rows - 1, panel.footer, theme.ui.muted, None);
    }
    PaletteDrawing {
        data: TerminalRenderData {
            rows,
            columns: columns as usize,
            cells,
            cursor: None,
            cursor_color: theme.cursor,
            cursor_shift: [0.; 2],
            scroll_shift: 0.,
            copy_mode_border: false,
            surface_background: background,
            scrollbar: None,
            scrollbar_hover: None,
            search_markers: Vec::new(),
            graphics: Vec::new(),
        },
        rect: layout.rect,
        metrics,
        text_offset: [padding as f32; 2],
        rectangles,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use terminal_core::{TerminalDimensions, TerminalState};

    #[test]
    fn developer_hud_stays_inside_content_and_hides_if_too_small() {
        for scale in [1.0, 1.25, 2.0] {
            let metrics =
                CellMetrics::from_physical((8.0 * scale) as u32, (16.0 * scale) as u32, 11.0);
            let values = std::array::from_fn(|_| "1234".to_owned());
            let draw =
                |size| hud_drawing(&values, size, 64, scale, metrics, &RenderTheme::default());
            let drawing = draw([800, 600]).unwrap();
            let [x, y, w, h] = drawing.rect;
            assert!(x > 0 && x + w < 800 && y > 64 && y + h < 600);
            assert_eq!(drawing.data.rows, 9);
            assert!(
                drawing
                    .data
                    .cells
                    .iter()
                    .any(|cell| cell.row == 8 && cell.character == '4')
            );
            assert!(draw([w, 600]).is_none());
            assert!(draw([800, 64 + h]).is_none());
        }
    }

    fn panel(selected: usize) -> PalettePanel {
        PalettePanel {
            query: String::new(),
            entries: (0..30).map(|i| format!("Command {i}")).collect(),
            selected,
            title: "Command Palette",
            placeholder: "Search commands…",
            empty_message: "No matching commands",
            footer: "↑↓ Navigate   Enter Run   Esc Close",
            ..PalettePanel::default()
        }
    }

    #[test]
    fn palette_hit_test_matches_visible_entry_rows_and_skips_chrome() {
        let panel = panel(29);
        let size = [800, 600];
        let scale = 1.0;
        let metrics = CellMetrics::from_physical(8, 16, 13.0);
        let layout = layout(&panel, size, 32, scale, metrics).unwrap();
        let x = (layout.rect[0] + layout.rect[2] / 2) as f64;
        let row_y = |row: usize| {
            (layout.rect[1] + layout.padding + row as u32 * layout.metrics.height()) as f64 + 1.0
        };

        assert_eq!(
            entry_at(&panel, size, 32, scale, metrics, [x, row_y(layout.header)]),
            Some(layout.first)
        );
        assert_eq!(
            entry_at(
                &panel,
                size,
                32,
                scale,
                metrics,
                [x, row_y(layout.header + layout.visible - 1)]
            ),
            Some(layout.first + layout.visible - 1)
        );
        assert_eq!(
            entry_at(&panel, size, 32, scale, metrics, [x, row_y(0)]),
            None
        );
        assert_eq!(
            entry_at(
                &panel,
                size,
                32,
                scale,
                metrics,
                [x, row_y(layout.header + layout.visible)]
            ),
            None
        );
        assert_eq!(
            entry_at(
                &panel,
                size,
                32,
                scale,
                metrics,
                [0.0, row_y(layout.header)]
            ),
            None
        );
    }

    #[test]
    fn palette_selection_stays_visible_and_bounds_follow_surface_and_scale() {
        let theme = RenderTheme::default();
        for scale in [1.0, 1.2, 2.0] {
            for size in [[800, 600], [320, 190], [160, 160]] {
                for selected in [0, 7, 15, 29] {
                    let draw = drawing(
                        &panel(selected),
                        size,
                        32,
                        scale,
                        CellMetrics::from_physical(8, 16, 13.0),
                        &theme,
                        0.5,
                    )
                    .unwrap();
                    assert!(draw.rect[0] + draw.rect[2] <= size[0]);
                    assert!(draw.rect[1] + draw.rect[3] <= size[1]);
                    assert!(draw.rect[1] >= 32);
                    assert!(
                        draw.data
                            .cells
                            .iter()
                            .any(|c| c.foreground == theme.ui.selected_foreground)
                    );
                    for cell in &draw.data.cells {
                        assert!(cell.column + cell.width <= draw.data.columns);
                        assert!(cell.row < draw.data.rows);
                    }
                }
            }
        }
    }

    #[test]
    fn palette_uses_live_semantic_colors_without_fading_text() {
        for light in [false, true] {
            let surface = if light { 0.95 } else { 0.08 };
            let foreground = if light { 0.08 } else { 0.95 };
            let mut theme = RenderTheme::default();
            theme.ui.background = Rgba([surface, surface, surface, 1.0]);
            theme.ui.foreground = Rgba([foreground, foreground, foreground, 1.0]);
            theme.ui.selected_background = Rgba([0.3, 0.4, 0.5, 1.0]);
            theme.ui.selected_foreground = theme.ui.foreground;
            let mut panel = panel(29);
            panel.query = "a very long query with the insertion end here".repeat(5);
            panel.entries[29] = "界e\u{301} long project command".repeat(5);
            for opacity in [0.0, 0.5, 0.85, 1.0] {
                let draw = drawing(
                    &panel,
                    [800, 600],
                    32,
                    1.0,
                    CellMetrics::from_physical(8, 16, 13.0),
                    &theme,
                    opacity,
                )
                .unwrap();
                assert_eq!(
                    draw.data.surface_background.0[..3],
                    theme.ui.background.0[..3]
                );
                assert!(draw.data.surface_background.0[3] >= 0.94);
                assert!(draw.data.cells.iter().all(|c| c.foreground.0[3] >= 0.9));
                assert!(draw.data.cells.iter().any(|c| c.character == '界'));
                assert!(
                    draw.data
                        .cells
                        .iter()
                        .any(|c| c.text.as_str() == "e\u{301}")
                );
                assert!(draw.data.cells.iter().any(|c| c.character == '…'));
            }
        }
    }

    #[test]
    fn picker_shares_layout_and_clips_unicode_with_activity_accents() {
        let mut picker = panel(29);
        picker.title = "Tab Picker";
        picker.placeholder = "Search tabs…";
        picker.empty_message = "No matching tabs";
        picker.footer = "↑↓ / j k Navigate   Enter Select   Esc Close";
        picker.entries[29] = format!("| {}", "界e\u{301} long tab title ".repeat(8));
        picker.accent_columns = vec![None; 30];
        picker.accent_columns[29] = Some(0);
        for scale in [1.0, 1.2, 2.0] {
            for size in [[800, 600], [320, 300]] {
                for light in [false, true] {
                    let mut theme = RenderTheme::default();
                    theme.ui.background = if light {
                        Rgba([0.95, 0.96, 0.98, 1.0])
                    } else {
                        Rgba([0.05, 0.06, 0.08, 1.0])
                    };
                    for opacity in [0.0, 0.5, 0.85, 1.0] {
                        let metrics = CellMetrics::from_physical(
                            (8.0 * scale) as u32,
                            (16.0 * scale) as u32,
                            13.0 * scale as f32,
                        );
                        let draw =
                            drawing(&picker, size, 32, scale, metrics, &theme, opacity).unwrap();
                        let reference =
                            drawing(&panel(29), size, 32, scale, metrics, &theme, opacity).unwrap();
                        assert_eq!(draw.rect, reference.rect);
                        assert_eq!(draw.rectangles, reference.rectangles);
                        assert_eq!(draw.data.surface_background.0[3], opacity.max(0.94));
                        assert_eq!(
                            draw.data.surface_background.0[..3],
                            theme.ui.background.0[..3]
                        );
                        assert!(draw.data.cells.iter().any(|c| c.character == '|'
                            && c.column == 0
                            && c.foreground == theme.ui.accent));
                        assert!(draw.data.cells.iter().any(|c| c.character == '…'));
                        assert!(
                            draw.data
                                .cells
                                .iter()
                                .any(|c| c.text.as_str() == "e\u{301}")
                        );
                        assert!(
                            draw.data
                                .cells
                                .iter()
                                .all(|c| c.column + c.width <= draw.data.columns)
                        );
                        assert!(draw.rect[0] + draw.rect[2] <= size[0]);
                        assert!(draw.rect[1] + draw.rect[3] <= size[1]);
                    }
                }
            }
        }
        picker.entries.clear();
        let draw = drawing(
            &picker,
            [800, 600],
            32,
            1.0,
            CellMetrics::from_physical(8, 16, 13.0),
            &RenderTheme::default(),
            0.5,
        )
        .unwrap();
        let row = |row| {
            draw.data
                .cells
                .iter()
                .filter(|c| c.row == row)
                .map(|c| c.text.as_str())
                .collect::<String>()
        };
        assert_eq!(row(0), "Tab Picker");
        assert_eq!(row(1), "Search tabs…");
        assert_eq!(row(2), "No matching tabs");
    }

    #[test]
    fn palette_dimming_preserves_surface_and_cell_alpha() {
        let mut state = TerminalState::new(TerminalDimensions::new(12, 4).unwrap());
        state.print_character('x').unwrap();
        let theme = RenderTheme::default();
        for opacity in [0.0, 0.5, 0.85, 1.0] {
            let mut data =
                TerminalRenderData::from_terminal_with_opacity(&state, &theme, opacity, true);
            let before = data.clone();
            dim(&mut data, &theme);
            assert_eq!(data.surface_background.0[3], opacity);
            for (after, before) in data.cells.iter().zip(before.cells.iter()) {
                assert_eq!(after.background.0[3], before.background.0[3]);
                assert_eq!(after.foreground.0[3], before.foreground.0[3]);
                assert_eq!(after.text, before.text);
            }
            assert!(data.cursor.is_none());
            assert!(data.cells[0].foreground.0[0] < before.cells[0].foreground.0[0]);
        }
    }
}
