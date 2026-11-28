use super::{
    glass::{Glass, Style},
    icons::Bitmap,
};
use daozai_cc_core::cache::Cache;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use windows::UI::Composition::Compositor;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::*,
            Direct3D11::*,
            DirectWrite::*,
            Dxgi::{Common::*, *},
        },
    },
    core::*,
};
use windows_numerics::{Matrix3x2, Vector2};

pub type Color = [f32; 4];
pub const WHITE: Color = [1., 1., 1., 1.];
pub const MUTED: Color = [0.973, 0.980, 1., 0.68];
pub const BLUE: Color = [10. / 255., 132. / 255., 1., 0.96];

pub fn bounds(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
fn color(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c[0],
        g: c[1],
        b: c[2],
        a: c[3],
    }
}

/// 所有浮层共享设备；全部隐藏时释放，显示时惰性重建。
#[derive(Default)]
pub struct DevicePool(RefCell<Option<Rc<Device>>>);
impl DevicePool {
    pub fn get(&self) -> Result<Rc<Device>> {
        if let Some(device) = self.0.borrow().as_ref() {
            return Ok(device.clone());
        }
        let device = Device::new()?;
        *self.0.borrow_mut() = Some(device.clone());
        Ok(device)
    }
    pub fn release(&self) {
        if let Some(device) = self.0.borrow_mut().take() {
            unsafe {
                device.d2d.ClearResources(0);
                if let Ok(dxgi) = device.d3d.cast::<IDXGIDevice3>() {
                    dxgi.Trim();
                }
            }
        }
    }
}

pub struct Device {
    d3d: ID3D11Device,
    d2d: ID2D1Device,
    dwrite: IDWriteFactory,
    composition: Compositor,
    factory: IDXGIFactory2,
}
impl Device {
    pub fn new() -> Result<Rc<Self>> {
        unsafe {
            let mut d3d = None;
            let create = |kind, out: &mut Option<ID3D11Device>| {
                D3D11CreateDevice(
                    None,
                    kind,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(out),
                    None,
                    None,
                )
            };
            if create(D3D_DRIVER_TYPE_HARDWARE, &mut d3d).is_err() {
                create(D3D_DRIVER_TYPE_WARP, &mut d3d)?;
            }
            let d3d = d3d.ok_or_else(|| Error::new(E_FAIL, "无法创建设备"))?;
            let dxgi: IDXGIDevice = d3d.cast()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d = d2d_factory.CreateDevice(&dxgi)?;
            Ok(Rc::new(Self {
                d3d,
                d2d,
                dwrite: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
                composition: Compositor::new()?,
                factory,
            }))
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.composition.Close();
    }
}

pub struct Canvas {
    pub device: Rc<Device>,
    context: ID2D1DeviceContext,
    swap: IDXGISwapChain1,
    glass: Glass,
    stroke: ID2D1StrokeStyle,
    bitmap: Option<ID2D1Bitmap1>,
    images: RefCell<Cache<usize, (Bitmap, ID2D1Bitmap1)>>,
    media_formats: RefCell<Cache<(u32, bool, bool), IDWriteTextFormat>>,
    formats: RefCell<Cache<(u32, bool), IDWriteTextFormat>>,
    brush: ID2D1SolidColorBrush,
    size: (u32, u32),
    appeared: Cell<bool>,
    pub dpi: u32,
}
impl Canvas {
    pub fn new(device: Rc<Device>, window: HWND, dpi: u32, style: Style) -> Result<Self> {
        unsafe {
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: 1,
                Height: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let swap = device
                .factory
                .CreateSwapChainForComposition(&device.d3d, &desc, None)?;
            let glass = Glass::new(&device.composition, &swap, window, style)?;
            let context = device
                .d2d
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let stroke = context.GetFactory()?.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    ..Default::default()
                },
                None,
            )?;
            Ok(Self {
                device,
                context: context.clone(),
                swap,
                glass,
                stroke,
                bitmap: None,
                images: RefCell::new(Cache::new(32, 2 * 1024 * 1024)),
                media_formats: RefCell::new(Cache::new(24, 24)),
                formats: RefCell::new(Cache::new(16, 16)),
                brush: context.CreateSolidColorBrush(&color(WHITE), None)?,
                size: (0, 0),
                appeared: Cell::new(false),
                dpi,
            })
        }
    }
    pub fn resize(&mut self, width: u32, height: u32, dpi: u32) -> Result<()> {
        unsafe {
            let size = (width.max(1), height.max(1));
            let changed = self.dpi != dpi.max(96) || self.size != size;
            self.dpi = dpi.max(96);
            self.context.SetDpi(self.dpi as f32, self.dpi as f32);
            if !changed {
                return Ok(());
            }
            self.context.SetTarget(None);
            self.bitmap = None;
            self.swap.ResizeBuffers(
                0,
                size.0,
                size.1,
                DXGI_FORMAT_UNKNOWN,
                DXGI_SWAP_CHAIN_FLAG(0),
            )?;
            let surface: IDXGISurface = self.swap.GetBuffer(0)?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: self.dpi as f32,
                dpiY: self.dpi as f32,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bitmap = self
                .context
                .CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
            self.context.SetTarget(&bitmap);
            self.bitmap = Some(bitmap);
            self.glass.resize(
                &self.device.composition,
                &self.device.d2d,
                size.0,
                size.1,
                self.dpi,
            )?;
            self.size = size;
            Ok(())
        }
    }
    pub fn begin(&self) {
        unsafe {
            self.context
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            self.context.BeginDraw();
            self.context.Clear(Some(&color([0., 0., 0., 0.])));
        }
    }
    pub fn finish(&self) -> Result<()> {
        unsafe {
            self.context.EndDraw(None, None)?;
            self.swap.Present(1, DXGI_PRESENT(0)).ok()?;
            if !self.appeared.replace(true) {
                self.glass.appear(&self.device.composition);
            }
            Ok(())
        }
    }
    pub fn round(&self, rect: D2D_RECT_F, radius: f32, fill: Color) {
        unsafe {
            self.brush.SetColor(&color(fill));
            self.context.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
            );
        }
    }
    pub fn outline(&self, rect: D2D_RECT_F, radius: f32, fill: Color) {
        unsafe {
            self.brush.SetColor(&color(fill));
            self.context.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
                1.,
                None,
            );
        }
    }
    pub fn text(&self, text: &str, rect: D2D_RECT_F, size: f32, bold: bool, fill: Color) {
        unsafe {
            let key = (size.to_bits(), bold);
            let mut formats = self.formats.borrow_mut();
            if formats.get(&key).is_none()
                && let Ok(format) = self.device.dwrite.CreateTextFormat(
                    w!("Microsoft YaHei UI"),
                    None,
                    if bold {
                        DWRITE_FONT_WEIGHT_SEMI_BOLD
                    } else {
                        DWRITE_FONT_WEIGHT_NORMAL
                    },
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("zh-CN"),
                )
            {
                let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                if let Ok(sign) = self.device.dwrite.CreateEllipsisTrimmingSign(&format) {
                    let _ = format.SetTrimming(
                        &DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            ..Default::default()
                        },
                        &sign,
                    );
                }
                formats.insert(key, format, 1);
            }
            if let Some(format) = formats.get(&key) {
                self.brush.SetColor(&color(fill));
                self.context.DrawText(
                    &text.encode_utf16().collect::<Vec<_>>(),
                    format,
                    &rect,
                    &self.brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
    }
    pub fn media_text(
        &self,
        text: &str,
        rect: D2D_RECT_F,
        size: f32,
        bold: bool,
        center: bool,
        fill: Color,
    ) {
        let key = (size.to_bits(), bold, center);
        let mut cache = self.media_formats.borrow_mut();
        unsafe {
            if cache.get(&key).is_none()
                && let Ok(f) = self.device.dwrite.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    if bold {
                        DWRITE_FONT_WEIGHT_SEMI_BOLD
                    } else {
                        DWRITE_FONT_WEIGHT_NORMAL
                    },
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("zh-CN"),
                )
            {
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = f.SetTextAlignment(if center {
                    DWRITE_TEXT_ALIGNMENT_CENTER
                } else {
                    DWRITE_TEXT_ALIGNMENT_LEADING
                });
                if let Ok(sign) = self.device.dwrite.CreateEllipsisTrimmingSign(&f) {
                    let _ = f.SetTrimming(
                        &DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            ..Default::default()
                        },
                        &sign,
                    );
                }
                cache.insert(key, f, 1);
            }
            if let Some(f) = cache.get(&key) {
                self.brush.SetColor(&color(fill));
                self.context.DrawText(
                    &text.encode_utf16().collect::<Vec<_>>(),
                    f,
                    &rect,
                    &self.brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
    }
    pub fn album_placeholder(&self, rect: D2D_RECT_F, radius: f32) {
        self.round(rect, radius, [0.98, 0.24, 0.42, 0.96]);
        let unit = (rect.right - rect.left) / 38.;
        let cx = (rect.right + rect.left) / 2.;
        let cy = (rect.bottom + rect.top) / 2.;
        unsafe {
            self.brush.SetColor(&color(WHITE));
            for (x, y) in [(-4.5, 5.), (4.5, 3.2)] {
                self.context.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: Vector2 {
                            X: cx + x * unit,
                            Y: cy + y * unit,
                        },
                        radiusX: 3. * unit,
                        radiusY: 2.4 * unit,
                    },
                    &self.brush,
                );
            }
        }
        self.line(
            cx - 1.8 * unit,
            cy + 4.6 * unit,
            cx - 1.8 * unit,
            cy - 6.8 * unit,
            1.8 * unit,
            WHITE,
        );
        self.line(
            cx + 7.2 * unit,
            cy + 2.8 * unit,
            cx + 7.2 * unit,
            cy - 8.5 * unit,
            1.8 * unit,
            WHITE,
        );
        self.line(
            cx - 1.8 * unit,
            cy - 6.8 * unit,
            cx + 7.2 * unit,
            cy - 8.5 * unit,
            2.8 * unit,
            WHITE,
        );
    }
    fn image_bitmap(&self, image: &Bitmap) -> Option<ID2D1Bitmap1> {
        if image.width == 0
            || image.height == 0
            || image.bgra.len() != (image.width * image.height * 4) as usize
        {
            return None;
        }
        let key = image.bgra.as_ptr() as usize;
        let mut images = self.images.borrow_mut();
        unsafe {
            if images.get(&key).is_none() {
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.,
                    dpiY: 96.,
                    ..Default::default()
                };
                if let Ok(bitmap) = self.context.CreateBitmap(
                    D2D_SIZE_U {
                        width: image.width,
                        height: image.height,
                    },
                    Some(image.bgra.as_ptr() as _),
                    image.width * 4,
                    &props,
                ) {
                    // 保留 Arc 像素所有权，防止地址复用导致纹理缓存命中错误。
                    images.insert(key, (image.clone(), bitmap), image.bgra.len());
                }
            }
            images.get(&key).map(|(_, bitmap)| bitmap.clone())
        }
    }
    pub fn image(&self, image: &Bitmap, rect: D2D_RECT_F) {
        if let Some(bitmap) = self.image_bitmap(image) {
            unsafe {
                self.context.DrawBitmap(
                    &bitmap,
                    Some(&rect),
                    1.,
                    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                    None,
                    None,
                );
            }
        }
    }
    pub fn faded_image(&self, image: &Bitmap, rect: D2D_RECT_F, opacity: f32) {
        if let Some(bitmap) = self.image_bitmap(image) {
            unsafe {
                self.context.DrawBitmap(
                    &bitmap,
                    Some(&rect),
                    opacity,
                    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                    None,
                    None,
                );
            }
        }
    }
    pub fn music_pill(&self, rect: D2D_RECT_F, radius: f32) {
        self.gradient(
            rect,
            radius,
            &[(0., [1., 1., 1., 0.13]), (1., [0.85, 0.90, 1., 0.065])],
            false,
            false,
        );
        self.gradient_width(
            bounds(
                rect.left + 0.425,
                rect.top + 0.425,
                rect.right - rect.left - 0.85,
                rect.bottom - rect.top - 0.85,
            ),
            radius - 0.425,
            &[
                (0., [1., 1., 1., 0.18]),
                (0.55, [1., 1., 1., 0.0396]),
                (1., [1., 1., 1., 0.0936]),
            ],
            true,
            true,
            0.85,
        );
    }
    pub fn image_rounded(&self, image: &Bitmap, rect: D2D_RECT_F, radius: f32) {
        if let Some(bitmap) = self.image_bitmap(image) {
            unsafe {
                if let Ok(brush) = self.context.CreateBitmapBrush(&bitmap, None, None) {
                    brush.SetInterpolationMode1(D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC);
                    brush.SetTransform(&Matrix3x2 {
                        M11: (rect.right - rect.left) / image.width as f32,
                        M12: 0.,
                        M21: 0.,
                        M22: (rect.bottom - rect.top) / image.height as f32,
                        M31: rect.left,
                        M32: rect.top,
                    });
                    self.context.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: radius,
                            radiusY: radius,
                        },
                        &brush,
                    );
                }
            }
        }
    }
    pub fn frosted(&self) -> bool {
        self.glass.frosted
    }
    pub fn paragraph(&self, text: &str, rect: D2D_RECT_F, size: f32, bold: bool, fill: Color) {
        let (line, lines) = daozai_cc_core::interaction::text_lines(size, rect.bottom - rect.top);
        if lines == 0 || text.is_empty() {
            return;
        }
        // 确保基础格式存在；空字符串不会产生可见像素。
        self.text("", rect, size, bold, fill);
        let formats = self.formats.borrow();
        let Some(format) = formats.peek(&(size.to_bits(), bold)) else {
            return;
        };
        unsafe {
            let text: Vec<u16> = text.encode_utf16().collect();
            if let Ok(layout) = self.device.dwrite.CreateTextLayout(
                &text,
                format,
                rect.right - rect.left,
                line * lines as f32,
            ) {
                let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
                let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                let _ =
                    layout.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, line, size * 1.12);
                self.brush.SetColor(&color(fill));
                self.context.DrawTextLayout(
                    Vector2 {
                        X: rect.left,
                        Y: rect.top,
                    },
                    &layout,
                    &self.brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
        }
    }
    pub fn gradient(
        &self,
        rect: D2D_RECT_F,
        radius: f32,
        stops: &[(f32, Color)],
        diagonal: bool,
        outline: bool,
    ) {
        self.gradient_width(rect, radius, stops, diagonal, outline, 1.15);
    }
    fn gradient_width(
        &self,
        rect: D2D_RECT_F,
        radius: f32,
        stops: &[(f32, Color)],
        diagonal: bool,
        outline: bool,
        width: f32,
    ) {
        let stops: Vec<_> = stops
            .iter()
            .map(|(at, c)| D2D1_GRADIENT_STOP {
                position: *at,
                color: color(*c),
            })
            .collect();
        unsafe {
            if let Ok(collection) = self.context.cast::<ID2D1RenderTarget>().and_then(|target| {
                target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            }) && let Ok(brush) = self.context.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: Vector2 {
                        X: rect.left,
                        Y: rect.top,
                    },
                    endPoint: Vector2 {
                        X: if diagonal { rect.right } else { rect.left },
                        Y: rect.bottom,
                    },
                },
                None,
                &collection,
            ) {
                let rounded = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: radius,
                    radiusY: radius,
                };
                if outline {
                    self.context
                        .DrawRoundedRectangle(&rounded, &brush, width, None);
                } else {
                    self.context.FillRoundedRectangle(&rounded, &brush);
                }
            }
        }
    }
    pub fn shell(&self, rect: D2D_RECT_F, radius: f32) {
        self.gradient(
            rect,
            radius,
            &[
                (0., [1., 1., 1., 0.16]),
                (0.34, [0.92, 0.96, 1., 0.04]),
                (1., [1., 1., 1., 0.]),
            ],
            false,
            false,
        );
        self.gradient(
            rect,
            radius,
            &[
                (0., [1., 1., 1., 0.]),
                (0.72, [1., 1., 1., 0.]),
                (1., [0.84, 0.92, 1., 0.055]),
            ],
            false,
            false,
        );
        let inner = D2D_RECT_F {
            left: rect.left + 0.6,
            top: rect.top + 0.6,
            right: rect.right - 0.6,
            bottom: rect.bottom - 0.6,
        };
        self.gradient(
            inner,
            radius - 0.6,
            &[
                (0., [1., 1., 1., 0.58]),
                (0.34, [0.88, 0.94, 1., 0.14]),
                (0.7, [0.86, 0.92, 1., 0.10]),
                (1., [1., 1., 1., 0.34]),
            ],
            true,
            true,
        );
    }
    pub fn capsule(&self, rect: D2D_RECT_F, radius: f32, hovered: bool) {
        self.round(
            rect,
            radius,
            [1., 1., 1., if hovered { 0.22 } else { 0.13 }],
        );
        self.gradient(
            rect,
            radius,
            &[
                (0., [1., 1., 1., 0.22]),
                (0.55, [1., 1., 1., 0.]),
                (1., [1., 1., 1., 0.]),
            ],
            false,
            false,
        );
        self.gradient(
            D2D_RECT_F {
                left: rect.left + 0.5,
                top: rect.top + 0.5,
                right: rect.right - 0.5,
                bottom: rect.bottom - 0.5,
            },
            radius - 0.5,
            &[
                (0., [1., 1., 1., 0.26]),
                (0.55, [1., 1., 1., 0.06]),
                (1., [1., 1., 1., 0.14]),
            ],
            true,
            true,
        );
    }
    pub fn slider(&self, y: f32, title: &str, value: Option<f32>, brightness: bool, muted: bool) {
        self.capsule(bounds(14., y, 320., 62.), 22., false);
        self.text(title, bounds(28., y + 5., 205., 21.), 12., true, WHITE);
        self.text(
            &value
                .map(|v| format!("{}%", (v * 100.).round() as i32))
                .unwrap_or("不支持".into()),
            bounds(if brightness { 276. } else { 250. }, y + 5., 44., 21.),
            11.,
            false,
            MUTED,
        );
        self.round(bounds(26., y + 30., 296., 22.), 11., [0., 0., 0., 0.28]);
        if let Some(value) = value {
            let width = (296. * value.clamp(0., 1.)).max(22.);
            self.round(bounds(26., y + 30., width, 22.), 11., WHITE);
            self.glyph(
                if brightness {
                    Glyph::Sun
                } else {
                    Glyph::Speaker
                },
                38.,
                y + 41.,
                13.5,
                [0.18, 0.20, 0.24, 0.9],
            );
            if muted {
                self.line(32., y + 36., 43., y + 46., 1.4, [0.18, 0.20, 0.24, 0.9]);
            }
        }
    }
    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, fill: Color) {
        unsafe {
            self.brush.SetColor(&color(fill));
            self.context.DrawLine(
                Vector2 { X: x0, Y: y0 },
                Vector2 { X: x1, Y: y1 },
                &self.brush,
                width,
                &self.stroke,
            );
        }
    }
    pub fn dot(&self, x: f32, y: f32, radius: f32, fill: Color) {
        unsafe {
            self.brush.SetColor(&color(fill));
            self.context.FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2 { X: x, Y: y },
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
            );
        }
    }
    fn path(&self, points: &[(f32, f32)], closed: bool, fill: Color) {
        if points.is_empty() {
            return;
        }
        unsafe {
            let _ = (|| -> Result<()> {
                let geometry = self.context.GetFactory()?.CreatePathGeometry()?;
                let sink = geometry.Open()?;
                sink.BeginFigure(
                    Vector2 {
                        X: points[0].0,
                        Y: points[0].1,
                    },
                    if closed {
                        D2D1_FIGURE_BEGIN_FILLED
                    } else {
                        D2D1_FIGURE_BEGIN_HOLLOW
                    },
                );
                let rest: Vec<_> = points[1..]
                    .iter()
                    .map(|(x, y)| Vector2 { X: *x, Y: *y })
                    .collect();
                sink.AddLines(&rest);
                sink.EndFigure(if closed {
                    D2D1_FIGURE_END_CLOSED
                } else {
                    D2D1_FIGURE_END_OPEN
                });
                sink.Close()?;
                self.brush.SetColor(&color(fill));
                if closed {
                    self.context.FillGeometry(&geometry, &self.brush, None);
                } else {
                    self.context
                        .DrawGeometry(&geometry, &self.brush, 1.5, &self.stroke);
                }
                Ok(())
            })();
        }
    }
    pub fn glyph(&self, glyph: Glyph, cx: f32, cy: f32, size: f32, fill: Color) {
        let u = size / 18.;
        let path = |points: &[(f32, f32)], closed| {
            let points: Vec<_> = points
                .iter()
                .map(|(x, y)| (cx + x * u, cy + y * u))
                .collect();
            self.path(&points, closed, fill);
        };
        let arc = |x: f32, y: f32, r: f32, a: f32, b: f32| {
            let points: Vec<_> = (0..=16)
                .map(|i| {
                    let angle = (a + (b - a) * i as f32 / 16.).to_radians();
                    (x + r * angle.cos(), y + r * angle.sin())
                })
                .collect();
            path(&points, false);
        };
        match glyph {
            Glyph::Wifi => {
                self.dot(cx, cy + 5.2 * u, 1.45 * u, fill);
                for radius in [4.3, 7.6, 10.9] {
                    arc(0., 5.2, radius, -134., -46.);
                }
            }
            Glyph::Bluetooth => path(
                &[
                    (-4., -3.4),
                    (4., 3.4),
                    (-0.2, 7.2),
                    (-0.2, -7.2),
                    (4., -3.4),
                    (-4., 3.4),
                ],
                false,
            ),
            Glyph::Sun => {
                self.dot(cx, cy, 3.6 * u, fill);
                for i in 0..8 {
                    let a = i as f32 * std::f32::consts::FRAC_PI_4;
                    self.line(
                        cx + 5.6 * u * a.cos(),
                        cy + 5.6 * u * a.sin(),
                        cx + 7.7 * u * a.cos(),
                        cy + 7.7 * u * a.sin(),
                        1.4,
                        fill,
                    );
                }
            }
            Glyph::Speaker => {
                path(
                    &[
                        (-7.2, -2.4),
                        (-4., -2.4),
                        (0., -5.8),
                        (0., 5.8),
                        (-4., 2.4),
                        (-7.2, 2.4),
                    ],
                    true,
                );
                arc(-0.5, 0., 5.6, -44., 44.);
                arc(-0.5, 0., 8., -44., 44.);
            }
            Glyph::Play => path(&[(-4., -6.5), (6., 0.), (-4., 6.5)], true),
            Glyph::Pause => {
                self.round(
                    bounds(cx - 5.2 * u, cy - 6.2 * u, 3.6 * u, 12.4 * u),
                    u,
                    fill,
                );
                self.round(
                    bounds(cx + 1.6 * u, cy - 6.2 * u, 3.6 * u, 12.4 * u),
                    u,
                    fill,
                );
            }
            Glyph::Previous | Glyph::Next => {
                let d = if matches!(glyph, Glyph::Previous) {
                    -1.
                } else {
                    1.
                };
                path(&[(-5.5 * d, -5.5), (1. * d, 0.), (-5.5 * d, 5.5)], true);
                path(&[(0., -5.5), (6.5 * d, 0.), (0., 5.5)], true);
                self.line(
                    cx + 7. * d * u,
                    cy - 5.5 * u,
                    cx + 7. * d * u,
                    cy + 5.5 * u,
                    1.6,
                    fill,
                );
            }
            Glyph::Bolt => path(
                &[
                    (1., -8.),
                    (-5., 1.),
                    (0., 1.),
                    (-1., 8.),
                    (6., -2.),
                    (1., -2.),
                ],
                true,
            ),
            Glyph::Screenshot => {
                arc(-4., 4., 3., 0., 360.);
                arc(4., 4., 3., 0., 360.);
                path(&[(-2., 2.), (6., -7.)], false);
                path(&[(2., 2.), (-6., -7.)], false);
            }
            Glyph::Network => {
                path(&[(-7., -2.), (-3., -6.), (1., -2.)], false);
                path(&[(-3., -6.), (-3., 7.)], false);
                path(&[(-1., 2.), (3., 6.), (7., 2.)], false);
                path(&[(3., 6.), (3., -7.)], false);
            }
            Glyph::Bell => {
                arc(0., -1., 5.5, -180., 0.);
                path(
                    &[
                        (-5.5, -1.),
                        (-5.5, 4.),
                        (-7., 5.5),
                        (7., 5.5),
                        (5.5, 4.),
                        (5.5, -1.),
                    ],
                    false,
                );
                self.dot(cx, cy + 7.5 * u, 1.3 * u, fill);
            }
            Glyph::Close => {
                path(&[(-4., -4.), (4., 4.)], false);
                path(&[(4., -4.), (-4., 4.)], false);
            }
            Glyph::Chevron => path(&[(-2., -4.), (2., 0.), (-2., 4.)], false),
            Glyph::Settings => {
                self.line(
                    cx - 7. * u,
                    cy - 4. * u,
                    cx + 7. * u,
                    cy - 4. * u,
                    1.5,
                    fill,
                );
                self.line(
                    cx - 7. * u,
                    cy + 4. * u,
                    cx + 7. * u,
                    cy + 4. * u,
                    1.5,
                    fill,
                );
                self.dot(cx + 3. * u, cy - 4. * u, 2.5 * u, fill);
                self.dot(cx - 3. * u, cy + 4. * u, 2.5 * u, fill);
            }
        }
    }
}
#[derive(Clone, Copy)]
pub enum Glyph {
    Wifi,
    Bluetooth,
    Sun,
    Speaker,
    Play,
    Pause,
    Previous,
    Next,
    Bolt,
    Screenshot,
    Network,
    Bell,
    Close,
    Chevron,
    Settings,
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            self.context.SetTarget(None);
        }
        self.bitmap = None;
        // Glass 的 Drop 解绑视觉树；随后释放交换链和纹理引用。
    }
}

// 编号：1：新增
// 主要修改内容：实现共享 D3D/Direct2D/DirectWrite/DirectComposition 渲染和 DWM 玻璃回退。
// 修改目的：原生透明圆角浮窗，不依赖浏览器；仅在状态变化时绘制，设备错误可重建。

// 编号：2：修改
// 主要修改内容：共享设备惰性创建/释放，交换链解绑清理；GPU 图片 32 项/2MiB、字体 16 项和单个画刷复用。
// 修改目的：隐藏窗口不占用交换链/纹理，重绘时避免重复上传同一图片和创建绘图对象。
// 完成后简述：没有新增渲染循环；缓存随 Canvas 释放，全隐藏时 Trim 并释放共享设备。

// 编号：3：修改
// 主要修改内容：透明前景接入分层圆角玻璃；MacDock 中性胶囊/光学高光、矢量图标与 DirectWrite 整行省略。
// 修改目的：修复矩形深蓝底、字符图标和半行裁切，并保持按需绘制。
// 完成后简述：继续共享 GPU/字体/图片缓存，隐藏时解绑释放，无常驻动画计时器。

// 编号：4：修改
// 主要修改内容：声音百分比为右侧二级页箭头预留位置。
// 修改目的：箭头、读数、滑块不重叠，保持原玻璃样式。
// 完成后简述：只改变静态布局，无新增渲染循环。

// 编号：5：修改
// 主要修改内容：离线固定图标弱化与MacDock音乐胶囊渐变/高光。
// 修改目的：保留真实图标，音乐观感按原参数适配。
// 完成后简述：复用有界图片缓存，按需绘制。
