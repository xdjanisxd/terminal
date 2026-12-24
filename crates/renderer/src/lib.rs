//! Project-owned GPU surface lifecycle.
//!
//! This crate owns GPU setup and terminal-state rendering, but never terminal
//! protocol semantics.

mod title_bar;
pub use title_bar::{CONTROL_WIDTH, TITLE_BAR_HEIGHT, TitleBar};
mod hints;
mod palette;
pub use hints::HintLabel;
pub use palette::PalettePanel;
mod font;
mod startup;
pub use startup::{
    initialize_startup_diagnostics, startup_diagnostics_enabled, startup_milestone, startup_stage,
};
mod throughput;
pub use throughput::ThroughputRenderStats;
mod gpu;
mod ligatures;
mod motion;
mod scrollbar;
mod snapshot;

pub use scrollbar::{ScrollbarGeometry, ScrollbarHit};

pub use font::{
    CellMetrics, FontProcessingError, FontRequest, GlyphBitmap, ShapedGlyph, ShapedText,
};
pub use snapshot::{
    CursorRenderData, OverlayLine, RenderCell, RenderText, RenderTheme, Rgba, ScrollbarRenderData,
    SearchHighlight, SearchMarker, TerminalRenderData, TextOverlay, UiRenderTheme,
};

use std::error::Error;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use winit::window::Window;

use crate::font::FontSystem;
use crate::gpu::{DrawResources, FrameContext, PaneDraw};

static DIAGNOSTICS_ENABLED: OnceLock<bool> = OnceLock::new();
static DIAGNOSTIC_SEQUENCE: AtomicU64 = AtomicU64::new(1);
static DIAGNOSTIC_FRAME_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// Whether native lifecycle diagnostics were explicitly enabled for this process.
pub fn diagnostics_enabled() -> bool {
    *DIAGNOSTICS_ENABLED.get_or_init(|| {
        std::env::var_os("TERMINAL_RENDERER_DIAGNOSTICS").is_some_and(|value| value == "1")
    })
}

/// Emits one ordered, opt-in native lifecycle diagnostic line.
///
/// This is intentionally renderer-owned so app and GPU lifecycle observations
/// share one sequence number without exposing `wgpu` details to the app.
pub fn emit_diagnostic(message: fmt::Arguments<'_>) {
    if diagnostics_enabled() {
        let sequence = DIAGNOSTIC_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        eprintln!("terminal-diagnostic seq={sequence} {message}");
    }
}

/// A validated physical surface size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurfaceSize {
    width: u32,
    height: u32,
}

impl SurfaceSize {
    /// Returns a size suitable for surface configuration, or `None` when minimized.
    pub fn new(width: u32, height: u32) -> Option<Self> {
        (width != 0 && height != 0).then_some(Self { width, height })
    }

    pub fn width(self) -> u32 {
        self.width
    }

    pub fn height(self) -> u32 {
        self.height
    }
}

/// The outcome of one redraw attempt without exposing `wgpu` types to the app.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RedrawOutcome {
    Presented,
    /// A frame was presented, then its suboptimal surface was reconfigured.
    PresentedSuboptimal,
    Reconfigured,
    Skipped,
    Exit,
}

/// A terminal and its physical viewport, supplied by the workspace owner.
pub struct PaneRenderInput<'a> {
    pub terminal: &'a terminal_core::TerminalState,
    pub rect: [u32; 4],
    pub focused: bool,
    pub scrollbar_hover: Option<ScrollbarHit>,
}

/// Renderer-owned surface state safe to include in native lifecycle diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RendererDiagnosticState {
    desired_size: Option<SurfaceSize>,
    configured_size: Option<SurfaceSize>,
}

impl RendererDiagnosticState {
    pub fn desired_size(self) -> Option<SurfaceSize> {
        self.desired_size
    }

    pub fn configured_size(self) -> Option<SurfaceSize> {
        self.configured_size
    }
}

/// A project-owned initialization failure for the native GPU surface.
#[derive(Debug)]
pub struct RendererInitError {
    message: String,
}

impl RendererInitError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for RendererInitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for RendererInitError {}

/// `wgpu` device, queue, and native surface lifecycle owned by the renderer.
pub struct Renderer {
    developer_hud: Option<[String; 8]>,
    title_bar: Option<TitleBar>,
    palette: Option<PalettePanel>,
    url_hints: Vec<HintLabel>,
    hint_pane: Option<[u32; 4]>,
    throughput: Option<ThroughputRenderStats>,
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    configuration: Option<wgpu::SurfaceConfiguration>,
    size: Option<SurfaceSize>,
    #[allow(dead_code)]
    font_system: FontSystem,
    logical_font_size: f32,
    cell_metrics: CellMetrics,
    draw_resources: Option<DrawResources>,
    theme: RenderTheme,
    background_opacity: f32,
    transparent_background_colors: bool,
    transparency_supported: bool,
    cursor_blink_visible: bool,
    motion: motion::Motion,
    animate_cursor: bool,
    ligatures: bool,
    custom_shader: Option<String>,
}

impl Renderer {
    /// Sets the values displayed by the non-interactive developer HUD.
    pub fn set_developer_hud(&mut self, values: Option<[String; 8]>) {
        self.developer_hud = values;
    }

    /// Returns the active graphics backend and glyph cache occupancy/capacity.
    pub fn hud_metrics(&self) -> (String, usize, usize) {
        let (entries, capacity) = self.font_system.glyph_cache_metrics();
        (
            format!("{:?}", self.adapter.get_info().backend),
            entries,
            capacity,
        )
    }

    /// Install a trusted WGSL post-processing function. None disables the effect.
    pub fn set_custom_shader(&mut self, source: Option<&str>) -> Result<(), String> {
        if self.custom_shader.as_deref() == source {
            return Ok(());
        }
        if let Some(config) = &self.configuration {
            let resources = self
                .draw_resources
                .get_or_insert_with(|| DrawResources::new(&self.device, config.format));
            resources.set_effect(&self.device, source)?;
        }
        self.custom_shader = source.map(str::to_owned);
        Ok(())
    }

    pub fn set_text_options(&mut self, animate_cursor: bool, ligatures: bool) {
        self.animate_cursor = animate_cursor;
        self.ligatures = ligatures;
    }

    pub fn reset_motion(&mut self) {
        self.motion = motion::Motion::default();
    }

    pub fn animate_wheel(&mut self, old: usize, new: usize) {
        self.motion.wheel(old, new, Instant::now());
    }

    pub fn animation_active(&self) -> bool {
        self.motion.active
    }

    /// Sets the phase used for blinking terminal cursors. Does not schedule redraws.
    pub fn set_cursor_blink_visible(&mut self, visible: bool) {
        self.cursor_blink_visible = visible;
    }

    /// Snapshot/reset opt-in aggregates at a workload boundary.
    pub fn throughput_stats(&self) -> Option<ThroughputRenderStats> {
        self.throughput
    }

    pub fn reset_throughput_stats(&mut self) {
        if let Some(stats) = &mut self.throughput {
            *stats = ThroughputRenderStats::default();
        }
    }

    /// Creates a surface for `window` and configures it when its size is non-zero.
    pub fn new(window: Arc<Window>) -> Result<Self, RendererInitError> {
        Self::new_with_font_request(window, FontRequest::default())
    }

    /// Creates a renderer with an explicitly selected initial terminal font.
    pub fn new_with_font_request(
        window: Arc<Window>,
        font_request: FontRequest,
    ) -> Result<Self, RendererInitError> {
        Self::new_with_font_settings(window, font_request, font::DEFAULT_LOGICAL_FONT_SIZE)
    }

    /// Creates a renderer with an initial font family and logical pixel size.
    pub fn new_with_font_settings(
        window: Arc<Window>,
        font_request: FontRequest,
        logical_font_size: f32,
    ) -> Result<Self, RendererInitError> {
        Self::new_with_window_settings(window, font_request, logical_font_size, 1.0)
    }

    pub fn new_with_window_settings(
        window: Arc<Window>,
        font_request: FontRequest,
        logical_font_size: f32,
        opacity: f32,
    ) -> Result<Self, RendererInitError> {
        Self::new_with_bold_intensity(window, font_request, logical_font_size, opacity, 1.0)
    }

    /// Bold intensity is fixed for this renderer, like the initial font family.
    pub fn new_with_bold_intensity(
        window: Arc<Window>,
        font_request: FontRequest,
        logical_font_size: f32,
        opacity: f32,
        bold_intensity: f32,
    ) -> Result<Self, RendererInitError> {
        if !bold_intensity.is_finite() || !(0.75..=1.25).contains(&bold_intensity) {
            return Err(RendererInitError::new(
                "bold intensity must be finite and in 0.75..=1.25",
            ));
        }
        #[cfg(target_os = "linux")]
        let background_opacity = if opacity.is_finite() && (0.0..=1.0).contains(&opacity) {
            opacity
        } else {
            1.0
        };
        #[cfg(not(target_os = "linux"))]
        let background_opacity = {
            let _ = opacity;
            1.0
        };
        startup_milestone("fonts-started");
        let font_stage = startup_stage("font-family-preparation");
        let font_system = FontSystem::load_system(font_request)
            .map_err(|error| {
                RendererInitError::new(format!("could not load terminal font: {error}"))
            })?
            .with_bold_intensity(bold_intensity);
        drop(font_stage);
        let metrics_stage = startup_stage("font-metrics");
        let cell_metrics = font_system
            .cell_metrics(window.scale_factor(), logical_font_size)
            .map_err(|error| {
                RendererInitError::new(format!("could not derive terminal cell metrics: {error}"))
            })?;
        drop(metrics_stage);
        startup_milestone("fonts-ready");
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = window.window_handle() {
            let backend = match handle.as_raw() {
                RawWindowHandle::Wayland(_) => "Wayland",
                RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_) => "X11",
                _ => "other",
            };
            emit_diagnostic(format_args!("renderer event=window backend={backend}"));
        }
        let size = SurfaceSize::new(window.inner_size().width, window.inner_size().height);
        startup_milestone("gpu-started");
        let (surface, adapter, device, queue) = initialize_gpu(&window)?;
        startup_milestone("gpu-ready");
        let info_stage = startup_stage("adapter-info");
        let adapter_info = adapter.get_info();
        drop(info_stage);
        startup::gpu_detail(format_args!("selected={adapter_info:?}"));
        emit_diagnostic(format_args!(
            "renderer event=adapter backend={:?} name={:?} driver={:?}",
            adapter_info.backend, adapter_info.name, adapter_info.driver
        ));

        let mut renderer = Self {
            developer_hud: None,
            title_bar: None,
            palette: None,
            url_hints: Vec::new(),
            hint_pane: None,
            throughput: throughput::enabled().then(ThroughputRenderStats::default),
            window,
            surface,
            adapter,
            device,
            queue,
            configuration: None,
            size,
            font_system,
            logical_font_size,
            cell_metrics,
            draw_resources: None,
            theme: RenderTheme::default(),
            background_opacity,
            transparent_background_colors: true,
            transparency_supported: false,
            cursor_blink_visible: true,
            motion: motion::Motion::default(),
            animate_cursor: false,
            ligatures: true,
            custom_shader: None,
        };
        renderer.reconfigure();
        emit_diagnostic(format_args!(
            "renderer event=created scale_factor={} bold_intensity={} cell_metrics={:?} state={:?}",
            renderer.window.scale_factor(),
            bold_intensity,
            renderer.cell_metrics,
            renderer.diagnostic_state()
        ));
        Ok(renderer)
    }

    /// Updates the desired surface size and configures only non-zero dimensions.
    pub fn resize(&mut self, width: u32, height: u32) -> bool {
        let size = SurfaceSize::new(width, height);
        if !needs_reconfigure(self.size, self.configuration.is_some(), size) {
            emit_diagnostic(format_args!(
                "renderer event=resize-skipped requested={width}x{height} state={:?}",
                self.diagnostic_state()
            ));
            return false;
        }
        emit_diagnostic(format_args!(
            "renderer event=resize requested={width}x{height} previous={:?}",
            self.diagnostic_state()
        ));
        self.reset_motion();
        self.size = size;
        let reconfigured = self.reconfigure();
        emit_diagnostic(format_args!(
            "renderer event=resize-complete reconfigured={reconfigured} state={:?}",
            self.diagnostic_state()
        ));
        reconfigured
    }

    /// Returns stable physical cell metrics for the current DPI scale.
    pub fn cell_metrics(&self) -> CellMetrics {
        self.cell_metrics
    }

    /// Returns only project-owned surface state for opt-in lifecycle diagnostics.
    pub fn diagnostic_state(&self) -> RendererDiagnosticState {
        RendererDiagnosticState {
            desired_size: self.size,
            configured_size: self.configuration.as_ref().and_then(|configuration| {
                SurfaceSize::new(configuration.width, configuration.height)
            }),
        }
    }

    /// Updates DPI-derived cell metrics without coupling font size to window size.
    pub fn set_scale_factor(&mut self, scale_factor: f64) -> Result<bool, FontProcessingError> {
        let metrics = self
            .font_system
            .cell_metrics(scale_factor, self.logical_font_size)?;
        if self.cell_metrics == metrics {
            return Ok(false);
        }
        self.cell_metrics = metrics;
        Ok(true)
    }

    /// Updates logical font size and returns whether cell metrics changed.
    pub fn set_font_size(
        &mut self,
        logical_font_size: f32,
        scale_factor: f64,
    ) -> Result<bool, FontProcessingError> {
        let metrics = self
            .font_system
            .cell_metrics(scale_factor, logical_font_size)?;
        let changed = self.cell_metrics != metrics;
        self.logical_font_size = logical_font_size;
        self.cell_metrics = metrics;
        Ok(changed)
    }

    /// Shapes one terminal text run with the selected initial font face.
    pub fn shape_text(
        &mut self,
        text: &str,
        pixels_per_em: f32,
    ) -> Result<ShapedText, FontProcessingError> {
        self.font_system.shape_text(text, pixels_per_em)
    }

    /// Rasterizes one shaped glyph into a CPU-side alpha bitmap.
    pub fn rasterize_glyph(
        &mut self,
        glyph: &ShapedGlyph,
        pixels_per_em: f32,
    ) -> Result<GlyphBitmap, FontProcessingError> {
        self.font_system.rasterize_glyph(glyph, pixels_per_em)
    }

    /// Acquires and presents an empty frame.
    pub fn redraw(&mut self) -> RedrawOutcome {
        self.redraw_data(None, false)
    }

    /// Converts terminal-core's resolved state and presents it without owning its semantics.
    pub fn redraw_terminal(&mut self, state: &terminal_core::TerminalState) -> RedrawOutcome {
        self.redraw_terminal_with_overlay(state, None)
    }

    pub fn redraw_terminal_with_overlay(
        &mut self,
        state: &terminal_core::TerminalState,
        overlay: Option<&TextOverlay>,
    ) -> RedrawOutcome {
        let size = self.window.inner_size();
        self.redraw_panes(
            &[PaneRenderInput {
                terminal: state,
                rect: [0, 0, size.width, size.height],
                focused: true,
                scrollbar_hover: None,
            }],
            overlay,
            false,
        )
    }

    pub fn redraw_panes(
        &mut self,
        panes: &[PaneRenderInput<'_>],
        overlay: Option<&TextOverlay>,
        show_copy_confirmation: bool,
    ) -> RedrawOutcome {
        let projection_start = Instant::now();
        let projection_stage = startup_stage("initial-projection");
        self.hint_pane = panes.iter().find(|pane| pane.focused).map(|pane| pane.rect);
        let now = Instant::now();
        self.motion.active = false;
        let scroll = panes.iter().find(|p| p.focused).and_then(|p| {
            let state = p.terminal;
            if overlay.is_some()
                || self.palette.is_some()
                || !self.url_hints.is_empty()
                || state.has_selection()
                || state.copy_mode_active()
                || state.active_screen() != terminal_core::ScreenKind::Primary
            {
                self.motion.cancel_scroll();
                return None;
            }
            let offset = state.viewport_offset();
            let pos = self
                .motion
                .scroll_position(offset, now)
                .min(state.scrollback_len() as f32);
            (pos != offset as f32).then_some(pos)
        });
        let mut data = project_panes_with_opacity(
            panes,
            overlay,
            &self.theme,
            self.effective_opacity(),
            self.transparent_background_colors,
            scroll,
        );
        for (input, (pane, _, _)) in panes.iter().zip(&mut data) {
            if input.focused {
                let target = pane
                    .cursor
                    .filter(|_| self.animate_cursor && !pane.copy_mode_border)
                    .map(|c| [c.column as f32, c.row as f32]);
                pane.cursor_shift = self.motion.cursor(target, now);
            }
            if self.ligatures {
                ligatures::group(&mut pane.cells);
            }
        }
        if !self.cursor_blink_visible {
            for (pane, _, _) in &mut data {
                if pane.cursor.is_some_and(|cursor| cursor.blinking) {
                    pane.cursor = None;
                }
            }
        }
        if self.palette.is_some() {
            for (pane, _, _) in &mut data {
                palette::dim(pane, &self.theme);
            }
        }
        drop(projection_stage);
        if let Some(stats) = &mut self.throughput {
            stats.projection += projection_start.elapsed();
        }
        emit_diagnostic(format_args!(
            "renderer event=pane-projection panes={} cells={} elapsed_us={}",
            data.len(),
            data.iter()
                .map(|(pane, _, _)| pane.cells.len())
                .sum::<usize>(),
            projection_start.elapsed().as_micros()
        ));
        self.redraw_data(Some(&data), show_copy_confirmation)
    }

    /// Linux composition policy; other platforms retain opaque rendering.
    pub fn set_background_opacity(&mut self, opacity: f32) {
        #[cfg(target_os = "linux")]
        if opacity.is_finite()
            && (0.0..=1.0).contains(&opacity)
            && self.background_opacity != opacity
        {
            self.background_opacity = opacity;
            self.reconfigure();
        }
        #[cfg(not(target_os = "linux"))]
        let _ = opacity;
    }

    /// Whether window opacity also applies to explicit and inverse cell backgrounds.
    pub fn set_transparent_background_colors(&mut self, transparent: bool) {
        self.transparent_background_colors = transparent;
    }

    fn effective_opacity(&self) -> f32 {
        if self.transparency_supported {
            self.background_opacity
        } else {
            1.0
        }
    }

    pub fn set_title_bar(&mut self, title_bar: Option<TitleBar>) {
        self.title_bar = title_bar;
    }

    pub fn set_url_hints(&mut self, labels: Vec<HintLabel>) {
        self.url_hints = labels;
    }

    pub fn set_palette(&mut self, palette: Option<PalettePanel>) {
        self.palette = palette;
    }

    /// Returns the visible palette entry under a physical window position.
    pub fn palette_entry_at(&self, position: [f64; 2]) -> Option<usize> {
        let panel = self.palette.as_ref()?;
        let size = self.window.inner_size();
        let scale = self.window.scale_factor();
        let top = if self.title_bar.is_some() {
            (TITLE_BAR_HEIGHT * scale).round() as u32
        } else {
            0
        };
        let metrics = self.font_system.cell_metrics(scale, 13.0).ok()?;
        palette::entry_at(
            panel,
            [size.width, size.height],
            top,
            scale,
            metrics,
            position,
        )
    }

    pub fn set_theme(&mut self, theme: RenderTheme) {
        self.theme = theme;
    }

    fn redraw_data(
        &mut self,
        data: Option<&[(TerminalRenderData, [u32; 4], bool)]>,
        show_copy_confirmation: bool,
    ) -> RedrawOutcome {
        let frame_id = DIAGNOSTIC_FRAME_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        emit_diagnostic(format_args!(
            "renderer frame={frame_id} event=frame-start state={:?}",
            self.diagnostic_state()
        ));
        if self.configuration.is_none() {
            let size = self.window.inner_size();
            emit_diagnostic(format_args!(
                "renderer frame={frame_id} event=frame-unconfigured window_size={}x{} state={:?}",
                size.width,
                size.height,
                self.diagnostic_state()
            ));
            if self.resize(size.width, size.height) {
                emit_diagnostic(format_args!(
                    "renderer frame={frame_id} event=frame-skipped reason=reconfigured"
                ));
                return RedrawOutcome::Reconfigured;
            }
            emit_diagnostic(format_args!(
                "renderer frame={frame_id} event=frame-skipped reason=unconfigured-no-drawable-size"
            ));
            return RedrawOutcome::Skipped;
        }

        let acquire_started = Instant::now();
        let acquisition_stage = startup_stage("surface-acquire");
        let acquired = self.surface.get_current_texture();
        drop(acquisition_stage);
        emit_diagnostic(format_args!(
            "renderer frame={frame_id} event=surface-acquire-complete elapsed_us={}",
            acquire_started.elapsed().as_micros()
        ));
        match acquired {
            Ok(frame) => {
                let frame_start = Instant::now();
                let suboptimal = frame.suboptimal;
                emit_diagnostic(format_args!(
                    "renderer frame={frame_id} event=surface-acquire result=ok suboptimal={suboptimal} state={:?}",
                    self.diagnostic_state()
                ));
                if let (Some(size), Some(configuration)) = (self.size, self.configuration.as_ref())
                {
                    let data = data.unwrap_or(&[]);
                    let opacity = self.effective_opacity();
                    let compose = opacity < 1.0 || self.custom_shader.is_some();
                    let draw_resources_created = self.draw_resources.is_none();
                    let resources = self.draw_resources.get_or_insert_with(|| {
                        DrawResources::new(&self.device, configuration.format)
                    });
                    let graphics_images = data
                        .iter()
                        .flat_map(|(pane, _, _)| {
                            pane.graphics
                                .iter()
                                .map(|placement| Arc::clone(&placement.image))
                        })
                        .collect::<Vec<_>>();
                    resources.prepare_graphics_frame(&self.device, &self.queue, &graphics_images);
                    let view_stage = startup_stage("frame-texture-view");
                    let view = frame
                        .texture
                        .create_view(&wgpu::TextureViewDescriptor::default());
                    drop(view_stage);
                    let draw_view = if compose {
                        resources.composition_target(&self.device, size)
                    } else {
                        view.clone()
                    };
                    let mut clear_next = true;
                    for (index, (pane_data, rect, focused)) in data.iter().enumerate() {
                        let rect = [
                            rect[0],
                            rect[1],
                            rect[2].min(size.width().saturating_sub(rect[0])),
                            rect[3].min(size.height().saturating_sub(rect[1])),
                        ];
                        if rect[2] == 0 || rect[3] == 0 {
                            continue;
                        }
                        let work = resources.draw_pane(
                            &self.device,
                            &self.queue,
                            FrameContext {
                                target: &draw_view,
                                surface_size: size,
                                cell_metrics: self.cell_metrics,
                                ui: &self.theme.ui,
                            },
                            pane_data,
                            &mut self.font_system,
                            PaneDraw {
                                text_offset: [0.0; 2],
                                rectangles: &[],
                                rect,
                                clear: clear_next,
                                focused_border: *focused,
                            },
                        );
                        clear_next = false;
                        if let Some(stats) = &mut self.throughput {
                            stats.generation += work.instance_generation;
                            stats.upload += work.buffer_upload;
                            stats.submission += work.submission;
                            stats.buffer_allocations += work.buffer_allocations as u64;
                            stats.buffer_bytes += work.buffer_bytes as u64;
                        }
                        emit_diagnostic(format_args!(
                            "renderer frame={frame_id} event=pane-rendered pane={index} cells={} instances={:?} draw_resources_created={} queue_submissions={}",
                            pane_data.cells.len(),
                            work.instances,
                            draw_resources_created,
                            work.queue_submissions,
                        ));
                    }
                    if (show_copy_confirmation || !self.url_hints.is_empty())
                        && let Some(rect) = self.hint_pane
                    {
                        let scale = self.window.scale_factor();
                        if let Ok(metrics) = self.font_system.cell_metrics(scale, 11.0) {
                            let drawings = hints::drawings(
                                &self.url_hints,
                                rect,
                                self.cell_metrics,
                                metrics,
                                &self.theme,
                                if self.transparency_supported {
                                    self.background_opacity
                                } else {
                                    1.0
                                },
                            );
                            let confirmation = show_copy_confirmation
                                .then(|| hints::copy_confirmation(rect, metrics, &self.theme))
                                .flatten();
                            for drawing in drawings.into_iter().chain(confirmation) {
                                resources.draw_pane(
                                    &self.device,
                                    &self.queue,
                                    FrameContext {
                                        target: &draw_view,
                                        surface_size: size,
                                        cell_metrics: metrics,
                                        ui: &self.theme.ui,
                                    },
                                    &drawing.data,
                                    &mut self.font_system,
                                    PaneDraw {
                                        rect: drawing.rect,
                                        clear: false,
                                        focused_border: false,
                                        text_offset: drawing.text_offset,
                                        rectangles: &drawing.rectangles,
                                    },
                                );
                            }
                        }
                    }
                    if let Some(bar) = &self.title_bar {
                        let scale = self.window.scale_factor();
                        if let Ok(metrics) = self.font_system.cell_metrics(scale, 13.0) {
                            let drawing = title_bar::drawing(
                                bar,
                                size.width(),
                                scale,
                                metrics,
                                &self.theme,
                                if self.transparency_supported {
                                    self.background_opacity
                                } else {
                                    1.0
                                },
                            );
                            resources.draw_pane(
                                &self.device,
                                &self.queue,
                                FrameContext {
                                    target: &draw_view,
                                    surface_size: size,
                                    cell_metrics: metrics,
                                    ui: &self.theme.ui,
                                },
                                &drawing.data,
                                &mut self.font_system,
                                PaneDraw {
                                    rect: [
                                        0,
                                        0,
                                        size.width(),
                                        ((TITLE_BAR_HEIGHT * scale).round() as u32)
                                            .min(size.height()),
                                    ],
                                    clear: clear_next,
                                    focused_border: false,
                                    text_offset: drawing.text_offset,
                                    rectangles: &drawing.rectangles,
                                },
                            );
                            clear_next = false;
                        }
                    }
                    if self.palette.is_some() || self.developer_hud.is_some() {
                        let scale = self.window.scale_factor();
                        let top = if self.title_bar.is_some() {
                            (TITLE_BAR_HEIGHT * scale).round() as u32
                        } else {
                            0
                        };
                        let viewport = [size.width(), size.height()];
                        let drawing = if let Some(panel) = &self.palette {
                            self.font_system
                                .cell_metrics(scale, 13.0)
                                .ok()
                                .and_then(|metrics| {
                                    palette::drawing(
                                        panel,
                                        viewport,
                                        top,
                                        scale,
                                        metrics,
                                        &self.theme,
                                        if self.transparency_supported {
                                            self.background_opacity
                                        } else {
                                            1.0
                                        },
                                    )
                                })
                        } else if self.url_hints.is_empty()
                            && !show_copy_confirmation
                            && let Some(values) = &self.developer_hud
                            && let Ok(metrics) = self.font_system.cell_metrics(scale, 11.0)
                        {
                            palette::hud_drawing(values, viewport, top, scale, metrics, &self.theme)
                        } else {
                            None
                        };
                        if let Some(drawing) = drawing {
                            resources.draw_pane(
                                &self.device,
                                &self.queue,
                                FrameContext {
                                    target: &draw_view,
                                    surface_size: size,
                                    cell_metrics: drawing.metrics,
                                    ui: &self.theme.ui,
                                },
                                &drawing.data,
                                &mut self.font_system,
                                PaneDraw {
                                    rect: drawing.rect,
                                    clear: false,
                                    focused_border: false,
                                    text_offset: drawing.text_offset,
                                    rectangles: &drawing.rectangles,
                                },
                            );
                        }
                    }
                    if clear_next && compose {
                        let mut color = self.theme.background.0;
                        color[3] = opacity;
                        clear_background(
                            &self.device,
                            &self.queue,
                            &draw_view,
                            color,
                            self.configuration.as_ref().unwrap().format,
                            false,
                        );
                    }
                    if compose {
                        let composition_started = Instant::now();
                        resources.compose(&self.device, &self.queue, &view);
                        if let Some(stats) = &mut self.throughput {
                            stats.submission += composition_started.elapsed();
                        }
                        emit_diagnostic(format_args!(
                            "renderer frame={frame_id} event=composed queue_submissions=1"
                        ));
                    }
                } else {
                    if self.effective_opacity() < 1.0 {
                        let view = frame.texture.create_view(&Default::default());
                        let mut color = self.theme.background.0;
                        color[3] = self.effective_opacity();
                        clear_background(
                            &self.device,
                            &self.queue,
                            &view,
                            color,
                            self.configuration.as_ref().unwrap().format,
                            true,
                        );
                    } else {
                        self.queue.submit(std::iter::empty());
                    }
                    emit_diagnostic(format_args!(
                        "renderer frame={frame_id} event=frame-rendered terminal_data=false"
                    ));
                }
                let notify_stage = startup_stage("pre-present-notify");
                self.window.pre_present_notify();
                drop(notify_stage);
                if let Some(stats) = &mut self.throughput {
                    stats.rendered += 1;
                }
                let present_stage = startup_stage("first-present");
                frame.present();
                drop(present_stage);
                if let Some(stats) = &mut self.throughput {
                    stats.presented += 1;
                    stats.render_present += acquire_started.elapsed();
                }
                emit_diagnostic(format_args!(
                    "renderer frame={frame_id} event=present-complete elapsed_us={}",
                    frame_start.elapsed().as_micros()
                ));
                if suboptimal && self.reconfigure() {
                    emit_diagnostic(format_args!(
                        "renderer frame={frame_id} event=frame-presented suboptimal=true outcome=reconfigured state={:?}",
                        self.diagnostic_state()
                    ));
                    RedrawOutcome::PresentedSuboptimal
                } else {
                    emit_diagnostic(format_args!(
                        "renderer frame={frame_id} event=frame-presented suboptimal={suboptimal} outcome=presented"
                    ));
                    RedrawOutcome::Presented
                }
            }
            Err(
                error @ (wgpu::SurfaceError::Lost
                | wgpu::SurfaceError::Outdated
                | wgpu::SurfaceError::Other),
            ) => {
                emit_diagnostic(format_args!(
                    "renderer frame={frame_id} event=surface-acquire result=error error={error:?} state={:?}",
                    self.diagnostic_state()
                ));
                if self.reconfigure() {
                    emit_diagnostic(format_args!(
                        "renderer frame={frame_id} event=surface-recovery-scheduled"
                    ));
                    RedrawOutcome::Reconfigured
                } else {
                    emit_diagnostic(format_args!(
                        "renderer frame={frame_id} event=frame-skipped reason=surface-unconfigured"
                    ));
                    RedrawOutcome::Skipped
                }
            }
            Err(wgpu::SurfaceError::Timeout) => {
                emit_diagnostic(format_args!(
                    "renderer frame={frame_id} event=surface-acquire result=error error=Timeout outcome=skipped"
                ));
                RedrawOutcome::Skipped
            }
            Err(wgpu::SurfaceError::OutOfMemory) => {
                emit_diagnostic(format_args!(
                    "renderer frame={frame_id} event=surface-acquire result=error error=OutOfMemory outcome=exit"
                ));
                RedrawOutcome::Exit
            }
        }
    }

    fn reconfigure(&mut self) -> bool {
        let Some(size) = self.size else {
            self.configuration = None;
            emit_diagnostic(format_args!(
                "renderer event=reconfigure result=skipped reason=zero-sized"
            ));
            return false;
        };
        let configuration_stage = startup_stage("surface-capabilities-and-config");
        let Some(mut configuration) =
            self.surface
                .get_default_config(&self.adapter, size.width(), size.height())
        else {
            self.configuration = None;
            emit_diagnostic(format_args!(
                "renderer event=reconfigure result=skipped reason=no-default-config size={}x{}",
                size.width(),
                size.height()
            ));
            return false;
        };
        self.transparency_supported = false;
        if self.background_opacity < 1.0 {
            let capabilities = self.surface.get_capabilities(&self.adapter);
            if supports_transparency(&capabilities.alpha_modes) {
                configuration.alpha_mode = wgpu::CompositeAlphaMode::PreMultiplied;
                self.transparency_supported = true;
            } else {
                eprintln!(
                    "window opacity unavailable: surface does not support premultiplied alpha; using opaque background"
                );
            }
        }
        emit_diagnostic(format_args!(
            "renderer event=opacity requested={} effective={} alpha_mode={:?}",
            self.background_opacity,
            self.effective_opacity(),
            configuration.alpha_mode
        ));
        drop(configuration_stage);
        let draw_resources_reset = needs_draw_resource_rebuild(
            self.configuration.as_ref().map(|current| current.format),
            configuration.format,
        );
        let present_mode = configuration.present_mode;
        let configure_started = Instant::now();
        let surface_stage = startup_stage("surface-configure");
        self.surface.configure(&self.device, &configuration);
        drop(surface_stage);
        let configure_us = configure_started.elapsed().as_micros();
        if draw_resources_reset {
            self.draw_resources = None;
        }
        self.configuration = Some(configuration);
        if self.draw_resources.is_none()
            && let Some(source) = self.custom_shader.take()
            && let Err(error) = self.set_custom_shader(Some(&source))
        {
            eprintln!("Could not restore custom shader: {error}");
        }
        emit_diagnostic(format_args!(
            "renderer event=reconfigure result=configured present_mode={present_mode:?} format={:?} draw_resources_reset={draw_resources_reset} configure_us={configure_us} state={:?}",
            self.configuration.as_ref().unwrap().format,
            self.diagnostic_state(),
        ));
        true
    }
}

fn gpu_backend_attempts(
    descriptor: wgpu::InstanceDescriptor,
    backend_override: bool,
) -> Vec<wgpu::InstanceDescriptor> {
    if cfg!(target_os = "windows")
        && !backend_override
        && descriptor.backends.contains(wgpu::Backends::DX12)
    {
        let mut dx12 = descriptor.clone();
        dx12.backends = wgpu::Backends::DX12;
        vec![dx12, descriptor]
    } else {
        vec![descriptor]
    }
}

// The renderer owns one atlas bind group (one texture plus DX12 sampler
// indexing), reused across panes and ordinary resizes. Leave ample room for
// retired resources during format changes without preallocating a million
// DX12 descriptors. Other limits, features and backend policy stay default.
fn renderer_device_descriptor() -> wgpu::DeviceDescriptor<'static> {
    wgpu::DeviceDescriptor {
        label: Some("terminal renderer device"),
        required_limits: wgpu::Limits {
            max_non_sampler_bindings: 16_384,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn initialize_gpu(
    window: &Arc<Window>,
) -> Result<
    (
        wgpu::Surface<'static>,
        wgpu::Adapter,
        wgpu::Device,
        wgpu::Queue,
    ),
    RendererInitError,
> {
    let gpu_stage = startup_stage("gpu-initialize");
    let policy_stage = startup_stage("gpu-backend-policy");
    let descriptor = wgpu::InstanceDescriptor::from_env_or_default();
    let backend_override = wgpu::Backends::from_env().is_some();
    let attempts = gpu_backend_attempts(descriptor, backend_override);
    drop(policy_stage);
    let mut last_error = None;
    for (attempt, descriptor) in attempts.into_iter().enumerate() {
        startup::gpu_detail(format_args!(
            "attempt={attempt} override={backend_override} instance={descriptor:?}"
        ));
        let result = (|| {
            let instance_stage = startup_stage("wgpu-instance");
            let instance = wgpu::Instance::new(&descriptor);
            drop(instance_stage);
            let surface_stage = startup_stage("surface-create");
            let surface = instance
                .create_surface(Arc::clone(window))
                .map_err(|error| {
                    RendererInitError::new(format!("could not create surface: {error}"))
                })?;
            drop(surface_stage);
            let adapter_stage = startup_stage("adapter-request");
            // Native wgpu-core does enumeration/selection in the call itself,
            // before returning its ready future. Keep the inclusive scope too.
            let call_stage = startup_stage("adapter-request-call");
            let adapter_future = instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                force_fallback_adapter: false,
                compatible_surface: Some(&surface),
            });
            drop(call_stage);
            let poll_stage = startup_stage("adapter-request-poll");
            let adapter_result = pollster::block_on(adapter_future);
            drop(poll_stage);
            let adapter = adapter_result.map_err(|error| {
                RendererInitError::new(format!("could not find adapter: {error}"))
            })?;
            drop(adapter_stage);
            startup_milestone("adapter-selected");
            let device_descriptor = renderer_device_descriptor();
            startup::gpu_detail(format_args!(
                "attempt={attempt} device={device_descriptor:?}"
            ));
            let device_stage = startup_stage("device-request");
            let call_stage = startup_stage("device-request-call");
            let device_future = adapter.request_device(&device_descriptor);
            drop(call_stage);
            let poll_stage = startup_stage("device-request-poll");
            let device_result = pollster::block_on(device_future);
            drop(poll_stage);
            let (device, queue) = device_result.map_err(|error| {
                RendererInitError::new(format!("could not create device: {error}"))
            })?;
            drop(device_stage);
            startup_milestone("device-queue-ready");
            Ok((surface, adapter, device, queue))
        })();
        match result {
            Ok(gpu) => {
                drop(gpu_stage);
                return Ok(gpu);
            }
            Err(error) => {
                emit_diagnostic(format_args!(
                    "renderer event=adapter-attempt-failed attempt={attempt} backends={:?} error={error}",
                    descriptor.backends
                ));
                last_error = Some(error);
            }
        }
    }
    Err(last_error.expect("at least one GPU backend is attempted"))
}

#[cfg(test)]
fn project_panes(
    panes: &[PaneRenderInput<'_>],
    overlay: Option<&TextOverlay>,
    theme: &RenderTheme,
) -> Vec<(TerminalRenderData, [u32; 4], bool)> {
    project_panes_with_opacity(panes, overlay, theme, 1.0, true, None)
}

fn project_panes_with_opacity(
    panes: &[PaneRenderInput<'_>],
    overlay: Option<&TextOverlay>,
    theme: &RenderTheme,
    opacity: f32,
    transparent_background_colors: bool,
    scroll: Option<f32>,
) -> Vec<(TerminalRenderData, [u32; 4], bool)> {
    let multiple = panes.len() > 1;
    panes
        .iter()
        .map(|pane| {
            let mut data = TerminalRenderData::project(
                pane.terminal,
                theme,
                opacity,
                transparent_background_colors,
                scroll.filter(|_| pane.focused),
            );
            data.scrollbar_hover = pane.scrollbar_hover;
            if !pane.focused {
                data.cursor = None;
                data.copy_mode_border = false;
            }
            if pane.focused
                && let Some(overlay) = overlay
            {
                data.apply_text_overlay(overlay, theme);
            }
            (data, pane.rect, multiple && pane.focused)
        })
        .collect()
}

fn clear_background(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::TextureView,
    color: [f32; 4],
    format: wgpu::TextureFormat,
    stored_premultiplication: bool,
) {
    let channel = |value: f32| {
        let decode = |value| Rgba([value, value, value, 1.0]).linearized().0[0];
        if format.is_srgb() {
            if stored_premultiplication {
                // Direct-to-surface empty frame: compositor expects stored RGB
                // premultiplied by alpha, just like the final composition pass.
                decode(value * color[3])
            } else {
                // Intermediate target: blend in linear light before composition.
                decode(value) * color[3]
            }
        } else {
            value * color[3]
        }
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("terminal empty background clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: channel(color[0]) as f64,
                        g: channel(color[1]) as f64,
                        b: channel(color[2]) as f64,
                        a: color[3] as f64,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
    }
    queue.submit(Some(encoder.finish()));
}

fn supports_transparency(modes: &[wgpu::CompositeAlphaMode]) -> bool {
    modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied)
}

fn needs_reconfigure(
    current_size: Option<SurfaceSize>,
    configured: bool,
    next_size: Option<SurfaceSize>,
) -> bool {
    current_size != next_size || (next_size.is_some() && !configured)
}

fn needs_draw_resource_rebuild(
    current_format: Option<wgpu::TextureFormat>,
    next_format: wgpu::TextureFormat,
) -> bool {
    current_format != Some(next_format)
}

#[cfg(test)]
mod tests {
    use super::{
        PaneRenderInput, SurfaceSize, gpu_backend_attempts, needs_draw_resource_rebuild,
        needs_reconfigure, project_panes,
    };

    #[test]
    fn default_backend_prefers_dx12_on_windows_with_fallback() {
        let descriptor = wgpu::InstanceDescriptor::default();
        let original_backends = descriptor.backends;
        let attempts = gpu_backend_attempts(descriptor, false);
        if cfg!(target_os = "windows") && original_backends.contains(wgpu::Backends::DX12) {
            assert_eq!(attempts.len(), 2);
            assert_eq!(attempts[0].backends, wgpu::Backends::DX12);
            assert_eq!(attempts[1].backends, original_backends);
        } else {
            assert_eq!(attempts.len(), 1);
            assert_eq!(attempts[0].backends, original_backends);
        }
    }

    #[test]
    fn explicit_backend_override_is_respected() {
        let descriptor = wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        };
        let attempts = gpu_backend_attempts(descriptor, true);
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].backends, wgpu::Backends::VULKAN);
    }

    #[test]
    fn pane_projection_keeps_both_outputs_and_only_the_focused_cursor() {
        use terminal_core::{TerminalDimensions, TerminalState};
        let mut left = TerminalState::new(TerminalDimensions::new(3, 2).unwrap());
        let mut right = TerminalState::new(TerminalDimensions::new(3, 2).unwrap());
        left.print_character('L').unwrap();
        right.print_character('R').unwrap();
        let data = project_panes(
            &[
                PaneRenderInput {
                    terminal: &left,
                    rect: [0, 0, 30, 40],
                    focused: false,
                    scrollbar_hover: Some(super::ScrollbarHit::Thumb),
                },
                PaneRenderInput {
                    terminal: &right,
                    rect: [30, 0, 31, 40],
                    focused: true,
                    scrollbar_hover: None,
                },
            ],
            None,
            &Default::default(),
        );
        assert_eq!(data.len(), 2);
        assert_eq!(data[0].1, [0, 0, 30, 40]);
        assert_eq!(data[1].1, [30, 0, 31, 40]);
        assert!(data[0].0.cells.iter().any(|cell| cell.character == 'L'));
        assert!(data[1].0.cells.iter().any(|cell| cell.character == 'R'));
        assert_eq!(data[0].0.cursor, None);
        assert_eq!(data[0].0.scrollbar_hover, Some(super::ScrollbarHit::Thumb));
        assert!(data[1].0.cursor.is_some());
        assert!(!data[0].2 && data[1].2);
    }

    #[test]
    fn surface_size_rejects_minimized_dimensions() {
        assert_eq!(SurfaceSize::new(0, 1), None);
        assert_eq!(SurfaceSize::new(1, 0), None);
        assert_eq!(SurfaceSize::new(0, 0), None);
    }

    #[test]
    fn surface_size_retains_nonzero_dimensions() {
        let size = SurfaceSize::new(800, 600).unwrap();
        assert_eq!((size.width(), size.height()), (800, 600));
    }

    #[test]
    fn unconfigured_nonzero_surface_is_reconfigured_even_at_the_same_size() {
        let size = SurfaceSize::new(800, 600);

        assert!(needs_reconfigure(size, false, size));
        assert!(!needs_reconfigure(size, true, size));
        assert!(needs_reconfigure(None, false, size));
        assert!(!needs_reconfigure(None, false, None));
    }

    #[test]
    fn resizing_with_the_same_surface_format_keeps_draw_resources() {
        assert!(!needs_draw_resource_rebuild(
            Some(wgpu::TextureFormat::Bgra8UnormSrgb),
            wgpu::TextureFormat::Bgra8UnormSrgb
        ));
        assert!(needs_draw_resource_rebuild(
            None,
            wgpu::TextureFormat::Bgra8UnormSrgb
        ));
        assert!(needs_draw_resource_rebuild(
            Some(wgpu::TextureFormat::Rgba8UnormSrgb),
            wgpu::TextureFormat::Bgra8UnormSrgb
        ));
    }
}

#[cfg(test)]
mod alpha_tests {
    #[test]
    fn only_explicit_premultiplication_is_supported() {
        use wgpu::CompositeAlphaMode::*;
        assert!(super::supports_transparency(&[Opaque, PreMultiplied]));
        assert!(!super::supports_transparency(&[
            Opaque,
            Auto,
            Inherit,
            PostMultiplied
        ]));
        assert!(!super::supports_transparency(&[]));
    }
}
