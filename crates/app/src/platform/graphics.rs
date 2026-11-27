use super::icons::Bitmap;
use std::rc::Rc;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::*,
            Direct3D11::*,
            DirectComposition::*,
            DirectWrite::*,
            Dwm::*,
            Dxgi::{Common::*, *},
        },
        System::Registry::*,
        UI::Controls::MARGINS,
    },
    core::*,
};

pub type Color = [f32; 4];
pub const WHITE: Color = [1., 1., 1., 1.];
pub const MUTED: Color = [0.76, 0.82, 0.94, 1.];
pub const BLUE: Color = [0.18, 0.48, 0.98, 1.];
pub const TILE: Color = [0.8, 0.86, 1., 0.14];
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

pub struct Device {
    d3d: ID3D11Device,
    d2d: ID2D1Device,
    dwrite: IDWriteFactory,
    composition: IDCompositionDevice,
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
                composition: DCompositionCreateDevice(&dxgi)?,
                factory,
            }))
        }
    }
}

pub struct Canvas {
    pub device: Rc<Device>,
    context: ID2D1DeviceContext,
    swap: IDXGISwapChain1,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    bitmap: Option<ID2D1Bitmap1>,
    size: (u32, u32),
    pub dpi: u32,
}
impl Canvas {
    pub fn new(device: Rc<Device>, window: HWND, dpi: u32) -> Result<Self> {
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
            let target = device.composition.CreateTargetForHwnd(window, true)?;
            let visual = device.composition.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            device.composition.Commit()?;
            let context = device
                .d2d
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let mut canvas = Self {
                device,
                context,
                swap,
                _target: target,
                _visual: visual,
                bitmap: None,
                size: (0, 0),
                dpi,
            };
            canvas.resize(1, 1, dpi)?;
            Ok(canvas)
        }
    }
    pub fn resize(&mut self, width: u32, height: u32, dpi: u32) -> Result<()> {
        unsafe {
            let size = (width.max(1), height.max(1));
            self.dpi = dpi.max(96);
            self.context.SetDpi(self.dpi as f32, self.dpi as f32);
            if self.size == size {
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
            self.size = size;
            Ok(())
        }
    }
    pub fn begin(&self) {
        unsafe {
            self.context.BeginDraw();
            self.context.Clear(Some(&color([0., 0., 0., 0.])));
        }
    }
    pub fn finish(&self) -> Result<()> {
        unsafe {
            self.context.EndDraw(None, None)?;
            self.swap.Present(1, DXGI_PRESENT(0)).ok()?;
            self.device.composition.Commit()
        }
    }
    pub fn round(&self, rect: D2D_RECT_F, radius: f32, fill: Color) {
        unsafe {
            if let Ok(brush) = self.context.CreateSolidColorBrush(&color(fill), None) {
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
    pub fn outline(&self, rect: D2D_RECT_F, radius: f32, fill: Color) {
        unsafe {
            if let Ok(brush) = self.context.CreateSolidColorBrush(&color(fill), None) {
                self.context.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: radius,
                        radiusY: radius,
                    },
                    &brush,
                    1.,
                    None,
                );
            }
        }
    }
    pub fn text(&self, text: &str, rect: D2D_RECT_F, size: f32, bold: bool, fill: Color) {
        unsafe {
            if let (Ok(format), Ok(brush)) = (
                self.device.dwrite.CreateTextFormat(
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
                ),
                self.context.CreateSolidColorBrush(&color(fill), None),
            ) {
                let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                self.context.DrawText(
                    &text.encode_utf16().collect::<Vec<_>>(),
                    &format,
                    &rect,
                    &brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
    }
    pub fn image(&self, image: &Bitmap, rect: D2D_RECT_F) {
        if image.width == 0
            || image.height == 0
            || image.bgra.len() != (image.width * image.height * 4) as usize
        {
            return;
        }
        unsafe {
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
                self.context.DrawBitmap(
                    &bitmap,
                    Some(&rect),
                    1.,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
            }
        }
    }
    pub fn tile(&self, x: f32, y: f32, w: f32, h: f32) {
        self.round(bounds(x, y, w, h), 18., TILE);
        self.outline(bounds(x, y, w, h), 18., [1., 1., 1., 0.22]);
    }
    pub fn slider(&self, y: f32, title: &str, value: Option<f32>, tint: Color) {
        self.tile(14., y, 344., 70.);
        self.text(title, bounds(28., y + 9., 260., 20.), 12., false, WHITE);
        self.text(
            &value
                .map(|v| format!("{}%", (v * 100.).round() as i32))
                .unwrap_or("不可用".into()),
            bounds(303., y + 9., 50., 20.),
            12.,
            false,
            MUTED,
        );
        self.round(
            bounds(28., y + 36., 312., 22.),
            11.,
            [0.02, 0.07, 0.2, 0.45],
        );
        if let Some(v) = value {
            let v = v.clamp(0., 1.);
            self.round(bounds(28., y + 36., 312. * v, 22.), 11., tint);
            self.round(bounds(28. + 312. * v - 13., y + 34., 26., 26.), 13., WHITE);
        }
    }
}

pub fn backdrop(window: HWND) -> bool {
    unsafe {
        let mut enabled = 1u32;
        let mut bytes = 4;
        let _ = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut enabled as *mut _ as _),
            Some(&mut bytes),
        );
        if enabled == 0 {
            return false;
        }
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(window, &margins);
        let dark = BOOL(1);
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as _,
            4,
        );
        let kind = DWMSBT_TRANSIENTWINDOW;
        DwmSetWindowAttribute(window, DWMWA_SYSTEMBACKDROP_TYPE, &kind as *const _ as _, 4).is_ok()
    }
}

// 编号：1：新增
// 主要修改内容：实现共享 D3D/Direct2D/DirectWrite/DirectComposition 渲染和 DWM 玻璃回退。
// 修改目的：原生透明圆角浮窗，不依赖浏览器；仅在状态变化时绘制，设备错误可重建。
