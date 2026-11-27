use super::{
    util::*,
    wake::{Sender, Wake},
};
use daozai_cc_core::model::App;
use std::{
    collections::HashMap,
    sync::{
        Arc,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
};
use windows::{
    Storage::Streams::{DataReader, IRandomAccessStreamReference},
    Win32::{
        Foundation::*,
        Graphics::{Gdi::*, Imaging::*},
        Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
        System::{Com::*, WinRT::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::*,
};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub bgra: Arc<[u8]>,
}
impl Bitmap {
    pub fn visible(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self
                .bgra
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] > 8)
    }
    pub fn fit(self, maximum: u32) -> Self {
        if self.width.max(self.height) <= maximum || self.width == 0 || self.height == 0 {
            return self;
        }
        let scale = maximum as f64 / self.width.max(self.height) as f64;
        let width = (self.width as f64 * scale).round().max(1.) as u32;
        let height = (self.height as f64 * scale).round().max(1.) as u32;
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let index = (((y * self.height / height) * self.width + x * self.width / width) * 4)
                    as usize;
                pixels.extend_from_slice(&self.bgra[index..index + 4]);
            }
        }
        Self {
            width,
            height,
            bgra: pixels.into(),
        }
    }
}
pub struct IconWorker {
    tx: SyncSender<(App, u32)>,
    pub rx: Receiver<(String, u32, Bitmap)>,
    pending: HashMap<String, u32>,
}
impl IconWorker {
    pub fn new(wake: Wake) -> Self {
        let (tx, requests) = mpsc::sync_channel::<(App, u32)>(8);
        let (results, rx) = Sender::channel(8, wake);
        thread::spawn(move || {
            if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                return;
            }
            while let Ok((app, size)) = requests.recv() {
                let image = extract(&app, size)
                    .map(|image| image.fit(size.min(128)))
                    .unwrap_or_default();
                if results.send((app.key, size, image)).is_err() {
                    break;
                }
            }
            unsafe {
                RoUninitialize();
            }
        });
        Self {
            tx,
            rx,
            pending: HashMap::new(),
        }
    }
    pub fn request(&mut self, app: &App, size: u32) {
        if self.pending.contains_key(&app.key) || self.pending.len() >= 8 {
            return;
        }
        let mut job = app.clone();
        job.windows.truncate(4);
        if self.tx.try_send((job, size.min(128))).is_ok() {
            self.pending.insert(app.key.clone(), size);
        }
    }
    pub fn complete(&mut self, key: &str, size: u32) {
        if self.pending.get(key) == Some(&size) {
            self.pending.remove(key);
        }
    }
    pub fn retain(&mut self, apps: &[App]) {
        self.pending
            .retain(|key, _| apps.iter().any(|a| &a.key == key));
    }
    pub fn invalidate(&mut self) {
        self.pending.clear();
    }
}
/// 通知 AppInfo logo 不可用时，按真实 AUMID 请求 Shell 图标；不生成彩色占位图。
pub fn application_icon(aumid: &str, size: u32) -> Option<Bitmap> {
    let app = App {
        aumid: aumid.into(),
        ..Default::default()
    };
    extract(&app, size)
        .map(|image| image.fit(size))
        .filter(Bitmap::visible)
}

fn extract(app: &App, size: u32) -> Option<Bitmap> {
    unsafe {
        if !app.aumid.is_empty() {
            let parsing = wide(&format!("shell:AppsFolder\\{}", app.aumid));
            if let Ok(factory) = SHCreateItemFromParsingName::<_, _, IShellItemImageFactory>(
                PCWSTR(parsing.as_ptr()),
                None,
            ) && let Ok(bitmap) = factory.GetImage(
                SIZE {
                    cx: size as i32,
                    cy: size as i32,
                },
                SIIGBF_ICONONLY,
            ) {
                let result = from_hbitmap(bitmap);
                let _ = DeleteObject(bitmap.into());
                if result.is_some() {
                    return result;
                }
            }
        }
        if !app.exe.is_empty() {
            let mut info = SHFILEINFOW::default();
            if SHGetFileInfoW(
                PCWSTR(wide(&app.exe).as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(0),
                Some(&mut info),
                std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON,
            ) != 0
            {
                let result = from_hicon(info.hIcon, size);
                let _ = DestroyIcon(info.hIcon);
                if result.is_some() {
                    return result;
                }
            }
        }
        for window in &app.windows {
            let mut value = 0usize;
            let _ = SendMessageTimeoutW(
                hwnd(window.handle),
                WM_GETICON,
                WPARAM(ICON_BIG as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                120,
                Some(&mut value),
            );
            if value == 0 {
                value = GetClassLongPtrW(hwnd(window.handle), GCLP_HICON);
            }
            if value != 0
                && let Some(bitmap) = from_hicon(HICON(value as *mut _), size)
            {
                return Some(bitmap);
            }
        }
        None
    }
}
unsafe fn from_hbitmap(bitmap: HBITMAP) -> Option<Bitmap> {
    let mut details = BITMAP::default();
    if GetObjectW(
        bitmap.into(),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut details as *mut _ as _),
    ) == 0
    {
        return None;
    }
    let (width, height) = (details.bmWidth, details.bmHeight.abs());
    if width <= 0 || height <= 0 || width > 256 || height > 256 {
        return None;
    }
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bytes = vec![0u8; width as usize * height as usize * 4];
    let dc = GetDC(None);
    let rows = GetDIBits(
        dc,
        bitmap,
        0,
        height as u32,
        Some(bytes.as_mut_ptr() as *mut _),
        &mut info,
        DIB_RGB_COLORS,
    );
    ReleaseDC(None, dc);
    if rows != height || bytes.iter().all(|value| *value == 0) {
        return None;
    }
    if bytes.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
        for p in bytes.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
    }
    Some(Bitmap {
        width: width as u32,
        height: height as u32,
        bgra: bytes.into(),
    })
}
unsafe fn from_hicon(icon: HICON, size: u32) -> Option<Bitmap> {
    let screen = GetDC(None);
    let dc = CreateCompatibleDC(Some(screen));
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let bitmap = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok();
    let result = bitmap.and_then(|bitmap| {
        let old = SelectObject(dc, bitmap.into());
        std::ptr::write_bytes(bits as *mut u8, 0, size as usize * size as usize * 4);
        let ok = DrawIconEx(dc, 0, 0, icon, size as i32, size as i32, 0, None, DI_NORMAL).is_ok();
        let mut bytes =
            std::slice::from_raw_parts(bits as *const u8, size as usize * size as usize * 4)
                .to_vec();
        // 旧图标没有 alpha，使用黑/白两次绘制恢复掩码透明度，而不填满黑色方框。
        if ok && bytes.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
            std::ptr::write_bytes(bits as *mut u8, 255, bytes.len());
            let _ = DrawIconEx(dc, 0, 0, icon, size as i32, size as i32, 0, None, DI_NORMAL);
            let white = std::slice::from_raw_parts(bits as *const u8, bytes.len());
            for (pixel, background) in bytes
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(white.as_chunks::<4>().0.iter())
            {
                pixel[3] = 255u8.saturating_sub(background[0].saturating_sub(pixel[0]));
            }
        }
        SelectObject(dc, old);
        let _ = DeleteObject(bitmap.into());
        ok.then_some(Bitmap {
            width: size,
            height: size,
            bgra: bytes.into(),
        })
    });
    let _ = DeleteDC(dc);
    ReleaseDC(None, screen);
    result
}

/// 仅从系统提供的流解码，限制 4 MiB 和 2048²，避免大型封面阻塞或耗尽内存。
pub fn stream_image(reference: impl Interface) -> Result<Bitmap> {
    let reference: IRandomAccessStreamReference = reference.cast()?;
    let stream = reference.OpenReadAsync()?.join()?;
    let size = stream.Size()?;
    if size == 0 || size > 4 * 1024 * 1024 {
        return Err(Error::new(E_FAIL, "图像流超出上限"));
    }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    let loaded = reader.LoadAsync(size as u32)?.join()?;
    if loaded != size as u32 {
        return Err(Error::new(E_FAIL, "图像流不完整"));
    }
    let mut bytes = vec![0; size as usize];
    reader.ReadBytes(&mut bytes)?;
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let memory = factory.CreateStream()?;
        memory.InitializeFromMemory(&bytes)?;
        let frame = factory
            .CreateDecoderFromStream(&memory, std::ptr::null(), WICDecodeMetadataCacheOnLoad)?
            .GetFrame(0)?;
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height)?;
        if width == 0 || height == 0 || width > 2048 || height > 2048 {
            return Err(Error::new(E_FAIL, "图像尺寸超出上限"));
        }
        // 解码后先缩放，CPU/GPU 缓存不保留原始 2048² 封面。
        let scaler = factory.CreateBitmapScaler()?;
        let ratio = (192. / width.max(height) as f64).min(1.);
        width = (width as f64 * ratio).round().max(1.) as u32;
        height = (height as f64 * ratio).round().max(1.) as u32;
        scaler.Initialize(&frame, width, height, WICBitmapInterpolationModeFant)?;
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.,
            WICBitmapPaletteTypeCustom,
        )?;
        let mut bgra = vec![0u8; width as usize * height as usize * 4];
        converter.CopyPixels(std::ptr::null(), width * 4, &mut bgra)?;
        Ok(Bitmap {
            width,
            height,
            bgra: bgra.into(),
        })
    }
}

// 编号：1：新增
// 主要修改内容：实现异步应用图标提取、透明图标掩码恢复、系统图像流解码。
// 修改目的：显示真实图标且不阻塞界面，限制图片和队列资源占用。

// 编号：2：修改
// 主要修改内容：共享像素 Arc、8 项有界按需图标任务、后台结果消息唤醒、封面缩放上限 192px。
// 修改目的：避免深拷贝、所有应用预取和原尺寸图片常驻；无任务时线程阻塞。
// 完成后简述：图标只提取可见项，图片缓存预算在 UI 统一执行，失败结果也可缓存。

// 编号：3：修改
// 主要修改内容：通知图标增加 Shell AUMID 回退与透明像素有效性检查。
// 修改目的：不再将空位图缓存成永久蓝色方块。
// 完成后简述：保留限尺寸、共享像素和有界按需提取。
