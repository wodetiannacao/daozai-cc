//! MacDock v3.2 的分层玻璃参数，按 Rust 生命周期组织；来源与 MIT 声明见 third_party。
use std::sync::Mutex;
use windows::{
    Foundation::{IPropertyValue, PropertyValue, TimeSpan},
    Graphics::{DirectX::*, Effects::*},
    UI::{
        Color,
        Composition::{Desktop::DesktopWindowTarget, *},
    },
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            Dwm::*,
            Dxgi::IDXGISwapChain1,
        },
        System::WinRT::{Composition::*, Graphics::Direct2D::*},
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
    core::*,
};
use windows_numerics::{Matrix3x2, Vector2, Vector3};

#[derive(Clone, Copy)]
pub struct Style {
    pub radius: f32,
    pub pad: f32,
    pub tint: f32,
    pub sigma: f32,
}
impl Style {
    pub const MUSIC: Self = Self {
        radius: 15.,
        pad: 0.,
        tint: 0.12,
        sigma: 30.,
    };
    pub const MUSIC_POPUP: Self = Self {
        radius: 22.,
        pad: 14.,
        tint: 0.36,
        sigma: 30.,
    };
    pub const TAIL: Self = Self {
        radius: 0.,
        pad: 0.,
        tint: 0.,
        sigma: 0.,
    };
    pub const PANEL: Self = Self {
        radius: 26.,
        pad: 14.,
        tint: 0.28,
        sigma: 34.,
    };
    pub const POPUP: Self = Self {
        radius: 20.,
        pad: 12.,
        tint: 0.36,
        sigma: 30.,
    };
    pub const NOTICE: Self = Self {
        radius: 20.,
        pad: 12.,
        tint: 0.40,
        sigma: 30.,
    };
}

#[derive(Clone, Copy)]
enum Kind {
    Saturation,
    Blur(f32),
}
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Effect {
    name: Mutex<HSTRING>,
    source: IGraphicsEffectSource,
    kind: Kind,
}
impl IGraphicsEffectSource_Impl for Effect_Impl {}
impl IGraphicsEffect_Impl for Effect_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(self.name.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
    fn SetName(&self, name: &HSTRING) -> Result<()> {
        *self.name.lock().unwrap_or_else(|e| e.into_inner()) = name.clone();
        Ok(())
    }
}
impl IGraphicsEffectD2D1Interop_Impl for Effect_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(match self.kind {
            Kind::Saturation => CLSID_D2D1Saturation,
            Kind::Blur(_) => CLSID_D2D1GaussianBlur,
        })
    }
    fn GetNamedPropertyMapping(
        &self,
        _: &PCWSTR,
        _: *mut u32,
        _: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> Result<()> {
        Err(E_INVALIDARG.into())
    }
    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(if matches!(self.kind, Kind::Saturation) {
            1
        } else {
            3
        })
    }
    fn GetProperty(&self, index: u32) -> Result<IPropertyValue> {
        match (self.kind, index) {
            (Kind::Saturation, 0) => PropertyValue::CreateSingle(1.94)?.cast(),
            (Kind::Blur(sigma), 0) => PropertyValue::CreateSingle(sigma)?.cast(),
            (Kind::Blur(_), 1) => {
                PropertyValue::CreateUInt32(D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32)?
                    .cast()
            }
            (Kind::Blur(_), 2) => {
                PropertyValue::CreateUInt32(D2D1_BORDER_MODE_HARD.0 as u32)?.cast()
            }
            _ => Err(E_INVALIDARG.into()),
        }
    }
    fn GetSource(&self, index: u32) -> Result<IGraphicsEffectSource> {
        if index == 0 {
            Ok(self.source.clone())
        } else {
            Err(E_INVALIDARG.into())
        }
    }
    fn GetSourceCount(&self) -> Result<u32> {
        Ok(1)
    }
}
fn frosted(compositor: &Compositor, sigma: f32) -> Result<CompositionEffectBrush> {
    let source = CompositionEffectSourceParameter::Create(&HSTRING::from("backdrop"))?;
    let saturation: IGraphicsEffect = Effect {
        name: Mutex::new(HSTRING::from("Saturation")),
        source: source.cast()?,
        kind: Kind::Saturation,
    }
    .into();
    let blur: IGraphicsEffect = Effect {
        name: Mutex::new(HSTRING::from("Blur")),
        source: saturation.cast()?,
        kind: Kind::Blur(sigma),
    }
    .into();
    let brush = compositor.CreateEffectFactory(&blur)?.CreateBrush()?;
    brush.SetSourceParameter(
        &HSTRING::from("backdrop"),
        &compositor.CreateHostBackdropBrush()?,
    )?;
    Ok(brush)
}

pub struct Glass {
    target: DesktopWindowTarget,
    root: ContainerVisual,
    plate: ContainerVisual,
    clip: CompositionRoundedRectangleGeometry,
    foreground: SpriteVisual,
    shadow: SpriteVisual,
    backdrop: SpriteVisual,
    tint: CompositionColorBrush,
    shadow_surface: Option<CompositionDrawingSurface>,
    style: Style,
    pub frosted: bool,
    scale: f32,
}
impl Glass {
    pub fn new(
        compositor: &Compositor,
        swap: &IDXGISwapChain1,
        window: HWND,
        style: Style,
    ) -> Result<Self> {
        let host_enabled = unsafe {
            // 不使用系统整窗 Acrylic/Mica、ExtendFrame 或系统非客户区阴影。
            let disabled = DWMSBT_NONE;
            let border = DWMWA_COLOR_NONE;
            let corners = DWMWCP_DONOTROUND;
            let policy = DWMNCRP_DISABLED;
            for (attribute, value) in [
                (
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    &disabled as *const _ as *const std::ffi::c_void,
                ),
                (DWMWA_BORDER_COLOR, &border as *const _ as _),
                (DWMWA_WINDOW_CORNER_PREFERENCE, &corners as *const _ as _),
                (DWMWA_NCRENDERING_POLICY, &policy as *const _ as _),
            ] {
                let _ = DwmSetWindowAttribute(window, attribute, value, 4);
            }
            let enable = if style.sigma > 0. { TRUE } else { FALSE };
            DwmSetWindowAttribute(
                window,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                &enable as *const _ as _,
                4,
            )
            .is_ok()
        };
        let interop: ICompositorInterop = compositor.cast()?;
        let target = unsafe {
            compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(window, true)?
        };
        let root = compositor.CreateContainerVisual()?;
        target.SetRoot(&root)?;
        let plate = compositor.CreateContainerVisual()?;
        let clip = compositor.CreateRoundedRectangleGeometry()?;
        let shadow = compositor.CreateSpriteVisual()?;
        let backdrop = compositor.CreateSpriteVisual()?;
        let tint = compositor.CreateColorBrushWithColor(Color {
            A: 0,
            R: 18,
            G: 22,
            B: 32,
        })?;
        let tint_visual = compositor.CreateSpriteVisual()?;
        tint_visual.SetRelativeSizeAdjustment(Vector2 { X: 1., Y: 1. })?;
        tint_visual.SetBrush(&tint)?;
        backdrop.SetRelativeSizeAdjustment(Vector2 { X: 1., Y: 1. })?;
        let foreground = compositor.CreateSpriteVisual()?;
        let surface = unsafe { interop.CreateCompositionSurfaceForSwapChain(swap)? };
        foreground.SetBrush(&compositor.CreateSurfaceBrushWithSurface(&surface)?)?;
        let frosted = style.sigma > 0.
            && host_enabled
            && transparency_enabled()
            && frosted(compositor, style.sigma)
                .and_then(|brush| backdrop.SetBrush(&brush))
                .is_ok();
        backdrop.SetIsVisible(frosted)?;
        if style.sigma > 0. {
            plate.SetClip(&compositor.CreateGeometricClipWithGeometry(&clip)?)?;
        }
        plate.Children()?.InsertAtTop(&backdrop)?;
        plate.Children()?.InsertAtTop(&tint_visual)?;
        plate.Children()?.InsertAtTop(&foreground)?;
        root.Children()?.InsertAtTop(&shadow)?;
        root.Children()?.InsertAtTop(&plate)?;
        Ok(Self {
            target,
            root,
            plate,
            clip,
            foreground,
            shadow,
            backdrop,
            tint,
            shadow_surface: None,
            style,
            frosted,
            scale: 0.,
        })
    }
    pub fn resize(
        &mut self,
        compositor: &Compositor,
        d2d: &ID2D1Device,
        width: u32,
        height: u32,
        dpi: u32,
    ) -> Result<()> {
        let scale = dpi as f32 / 96.;
        if self.frosted && self.scale != scale {
            match frosted(compositor, self.style.sigma * scale) {
                Ok(brush) => self.backdrop.SetBrush(&brush)?,
                Err(_) => {
                    self.frosted = false;
                    self.backdrop.SetIsVisible(false)?;
                }
            }
        }
        self.scale = scale;
        let pad = (self.style.pad * scale).round();
        let size = Vector2 {
            X: width as f32,
            Y: height as f32,
        };
        self.root.SetSize(Vector2 {
            X: size.X + 2. * pad,
            Y: size.Y + 2. * pad,
        })?;
        self.plate.SetOffset(Vector3 {
            X: pad,
            Y: pad,
            Z: 0.,
        })?;
        self.plate.SetSize(size)?;
        self.foreground.SetSize(size)?;
        self.clip.SetSize(size)?;
        self.clip.SetCornerRadius(Vector2 {
            X: self.style.radius * scale,
            Y: self.style.radius * scale,
        })?;
        let alpha = if self.style.sigma == 0. {
            0
        } else if self.frosted {
            (255. * self.style.tint).round() as u8
        } else {
            238
        };
        self.tint.SetColor(Color {
            A: alpha,
            R: 18,
            G: 22,
            B: 32,
        })?;
        if pad > 0. && self.draw_shadow(compositor, d2d, size, pad, scale).is_err() {
            let _ = self.shadow.SetBrush(None);
            self.shadow_surface = None;
        }
        Ok(())
    }
    fn draw_shadow(
        &mut self,
        compositor: &Compositor,
        d2d: &ID2D1Device,
        size: Vector2,
        pad: f32,
        scale: f32,
    ) -> Result<()> {
        unsafe {
            let graphics = compositor
                .cast::<ICompositorInterop>()?
                .CreateGraphicsDevice(d2d)?;
            let width = (size.X + pad * 2.) as i32;
            let height = (size.Y + pad * 2.) as i32;
            let surface = graphics.CreateDrawingSurface2(
                windows::Graphics::SizeInt32 {
                    Width: width,
                    Height: height,
                },
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                DirectXAlphaMode::Premultiplied,
            )?;
            let resource = d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let command = resource.CreateCommandList()?;
            resource.SetTarget(&command);
            resource.BeginDraw();
            resource.Clear(Some(&D2D1_COLOR_F::default()));
            let brush = resource.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.,
                    g: 0.,
                    b: 0.,
                    a: 1.,
                },
                None,
            )?;
            let radius = self.style.radius * scale;
            resource.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: pad,
                        top: pad,
                        right: pad + size.X,
                        bottom: pad + size.Y,
                    },
                    radiusX: radius,
                    radiusY: radius,
                },
                &brush,
            );
            resource.EndDraw(None, None)?;
            resource.SetTarget(None);
            command.Close()?;
            let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
            let mut offset = POINT::default();
            let context: ID2D1DeviceContext = interop.BeginDraw(None, &mut offset)?;
            context.SetDpi(96., 96.);
            context.SetTransform(&Matrix3x2 {
                M11: 1.,
                M12: 0.,
                M21: 0.,
                M22: 1.,
                M31: offset.x as f32,
                M32: offset.y as f32,
            });
            context.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: 0.,
                    top: 0.,
                    right: width as f32,
                    bottom: height as f32,
                },
                D2D1_ANTIALIAS_MODE_ALIASED,
            );
            let result = (|| -> Result<()> {
                context.Clear(Some(&D2D1_COLOR_F::default()));
                let effect = context.CreateEffect(&CLSID_D2D1Shadow)?;
                effect.SetInput(0, &command, true);
                effect.SetValue(
                    D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION.0 as u32,
                    D2D1_PROPERTY_TYPE_FLOAT,
                    &(4.8 * scale).to_ne_bytes(),
                )?;
                let color: [f32; 4] = [0., 0., 0., 0.50];
                let bytes = std::slice::from_raw_parts(color.as_ptr() as *const u8, 16);
                effect.SetValue(
                    D2D1_SHADOW_PROP_COLOR.0 as u32,
                    D2D1_PROPERTY_TYPE_VECTOR4,
                    bytes,
                )?;
                context.DrawImage(
                    &effect.GetOutput()?,
                    Some(&Vector2 {
                        X: 0.,
                        Y: 2.2 * scale,
                    }),
                    None,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    D2D1_COMPOSITE_MODE_SOURCE_OVER,
                );
                Ok(())
            })();
            context.PopAxisAlignedClip();
            let end = interop.EndDraw();
            result?;
            end?;
            self.shadow
                .SetBrush(&compositor.CreateSurfaceBrushWithSurface(&surface)?)?;
            self.shadow.SetSize(Vector2 {
                X: width as f32,
                Y: height as f32,
            })?;
            self.shadow_surface = Some(surface);
            Ok(())
        }
    }
    /// 一次性合成动画；系统合成器完成后停在最终帧，没有应用帧计时器。
    pub fn appear(&self, compositor: &Compositor) {
        // 贴靠窗口需要在确认重新显示后立刻可见可点，不重播淡入。
        if self.style.pad == 0. {
            return;
        }
        let mut animate = TRUE;
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some(&mut animate as *mut _ as _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
        if self.style.sigma == 0. || !animate.as_bool() {
            return;
        }
        let _ = (|| -> Result<()> {
            let opacity = compositor.CreateScalarKeyFrameAnimation()?;
            opacity.InsertKeyFrame(0., 0.)?;
            opacity.InsertKeyFrame(1., 1.)?;
            opacity.SetDuration(TimeSpan {
                Duration: 2_200_000,
            })?;
            opacity.SetIterationBehavior(AnimationIterationBehavior::Count)?;
            opacity.SetIterationCount(1)?;
            opacity.SetStopBehavior(AnimationStopBehavior::SetToFinalValue)?;
            self.root
                .StartAnimation(&HSTRING::from("Opacity"), &opacity)?;
            Ok(())
        })();
    }
}
impl Drop for Glass {
    fn drop(&mut self) {
        let _ = self.root.StopAnimation(&HSTRING::from("Opacity"));
        let _ = self.foreground.SetBrush(None);
        let _ = self.backdrop.SetBrush(None);
        let _ = self.shadow.SetBrush(None);
        let _ = self.target.SetRoot(None);
        let _ = self.target.Close();
    }
}
fn transparency_enabled() -> bool {
    use windows::Win32::System::Registry::*;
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
        let mut contrast = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        let high_contrast = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some(&mut contrast as *mut _ as _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && contrast.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0;
        enabled != 0 && !high_contrast
    }
}

// 编号：1：新增
// 主要修改内容：HostBackdrop/高斯模糊/饱和度、圆角裁剪、独立 tint/透明前景和圆角 Gaussian 阴影。
// 修改目的：适配 MacDock GlassSurfaceWindow/BackdropEffects 的合成拓扑，去掉系统矩形底和边框。
// 完成后简述：表面随隐藏释放；仅显示时执行 220ms 合成器动画，不恢复常驻帧循环。

// 编号：3：修改
// 主要修改内容：音乐胶囊/控台的MacDock圆角、背景和阴影参数。
// 修改目的：212DIP胶囊与328×188控台共用透明玻璃。
// 完成后简述：无单独持续合成循环，隐藏由Surface释放。

// 编号：4：修改；主要修改内容：无阴影边距的贴靠窗口跳过首显透明动画；修改目的：恢复后立即可见；完成后简述：面板、通知和控台仍使用原过渡。
