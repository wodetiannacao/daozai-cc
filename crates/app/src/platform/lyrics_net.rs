//! 两个固定 HTTPS 来源；容量一邮箱、代次取消、有限响应和仅内存缓存。
use super::util::wide;
use daozai_cc_core::{
    lyrics::{self, Line},
    runtime::Signal,
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Data::Json::*,
    Win32::{Networking::WinHttp::*, System::WinRT::*},
    core::*,
};
pub struct Request {
    pub epoch: u64,
    pub key: String,
    pub title: String,
    pub artist: String,
}
pub struct Reply {
    pub epoch: u64,
    pub key: String,
    pub lines: Vec<Line>,
}
pub struct Worker {
    pending: Arc<Mutex<Option<Request>>>,
    pub result: Arc<Mutex<Option<Reply>>>,
    signal: Arc<Signal>,
    generation: Arc<AtomicU64>,
}
impl Worker {
    pub fn start(wake: Arc<Signal>, allowed: Arc<AtomicBool>) -> Self {
        let pending = Arc::new(Mutex::new(None::<Request>));
        let result = Arc::new(Mutex::new(None));
        let signal = Arc::new(Signal::default());
        let generation = Arc::new(AtomicU64::new(0));
        let (jobs, results, changed, token) = (
            pending.clone(),
            result.clone(),
            signal.clone(),
            generation.clone(),
        );
        thread::spawn(move || {
            if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                while changed.wait(None) {
                    if let Some(job) = jobs.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        *results.lock().unwrap_or_else(|e| e.into_inner()) = Some(Reply {
                            epoch: job.epoch,
                            key: job.key,
                            lines: Vec::new(),
                        });
                        wake.notify();
                    }
                }
                return;
            }
            let mut cache: std::collections::VecDeque<(String, Vec<Line>, Instant)> =
                std::collections::VecDeque::new();
            while changed.wait(None) {
                let Some(job) = jobs.lock().unwrap_or_else(|e| e.into_inner()).take() else {
                    continue;
                };
                if token.load(Ordering::Acquire) != job.epoch {
                    continue;
                }
                let lines = if let Some((_, lines, _)) = cache
                    .iter()
                    .find(|(key, _, at)| key == &job.key && at.elapsed() < Duration::from_secs(600))
                {
                    lines.clone()
                } else {
                    let lines = fetch(&job, &token, &allowed);
                    let size = |v: &Vec<Line>| v.iter().map(|l| l.text.len() + 24).sum::<usize>();
                    cache.push_back((job.key.clone(), lines.clone(), Instant::now()));
                    while cache.len() > 32
                        || cache.iter().map(|(_, l, _)| size(l)).sum::<usize>() > 2 * 1024 * 1024
                    {
                        cache.pop_front();
                    }
                    lines
                };
                if token.load(Ordering::Acquire) == job.epoch {
                    *results.lock().unwrap_or_else(|e| e.into_inner()) = Some(Reply {
                        epoch: job.epoch,
                        key: job.key,
                        lines,
                    });
                    wake.notify();
                }
            }
            unsafe {
                RoUninitialize();
            }
        });
        Self {
            pending,
            result,
            signal,
            generation,
        }
    }
    pub fn submit(&self, request: Request) {
        self.generation.store(request.epoch, Ordering::Release);
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(request);
        self.signal.notify();
    }
    pub fn cancel(&self, epoch: u64) {
        self.generation.store(epoch, Ordering::Release);
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        self.result.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.signal.stop();
    }
}
struct Internet(*mut std::ffi::c_void);
impl Drop for Internet {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}
fn get(
    host: &str,
    path: &str,
    job: &Request,
    epoch: &AtomicU64,
    started: Instant,
    allowed: &AtomicBool,
) -> Option<String> {
    if !allowed.load(Ordering::Acquire)
        || epoch.load(Ordering::Acquire) != job.epoch
        || started.elapsed() > Duration::from_secs(8)
    {
        return None;
    }
    unsafe {
        let session = Internet(WinHttpOpen(
            w!("DaozaiCC/0.1.4"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return None;
        }
        WinHttpSetTimeouts(session.0, 1000, 1000, 1000, 1500).ok()?;
        let conn = Internet(WinHttpConnect(
            session.0,
            PCWSTR(wide(host).as_ptr()),
            443,
            0,
        ));
        if conn.0.is_null() {
            return None;
        }
        let req = Internet(WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            PCWSTR(wide(path).as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if req.0.is_null() {
            return None;
        }
        // 禁止重定向到其它主机；不发送 Cookie/账号/诊断数据。
        let redirect = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&redirect.to_ne_bytes()),
        )
        .ok()?;
        if !allowed.load(Ordering::Acquire) || epoch.load(Ordering::Acquire) != job.epoch {
            return None;
        }
        let header = wide(if host == "music.163.com" {
            "Referer: https://music.163.com/\r\n"
        } else {
            ""
        });
        WinHttpSendRequest(req.0, Some(&header[..header.len() - 1]), None, 0, 0, 0).ok()?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).ok()?;
        let mut status = 0u32;
        let mut len = 4;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut _ as _),
            &mut len,
            std::ptr::null_mut(),
        )
        .ok()?;
        if status != 200 {
            return None;
        }
        let mut body = Vec::new();
        loop {
            if !allowed.load(Ordering::Acquire)
                || epoch.load(Ordering::Acquire) != job.epoch
                || started.elapsed() > Duration::from_secs(8)
            {
                return None;
            }
            let mut buf = [0u8; 8192];
            let mut read = 0;
            WinHttpReadData(req.0, buf.as_mut_ptr() as _, buf.len() as u32, &mut read).ok()?;
            if read == 0 {
                break;
            }
            if body.len() + read as usize > lyrics::MAX_BYTES {
                return None;
            }
            body.extend_from_slice(&buf[..read as usize]);
        }
        String::from_utf8(body).ok()
    }
}
fn parse_field(object: &JsonObject, name: &str) -> Vec<Line> {
    object
        .GetNamedString(&HSTRING::from(name))
        .map(|s| lyrics::parse(&s.to_string()))
        .unwrap_or_default()
}
fn fetch(job: &Request, epoch: &AtomicU64, allowed: &AtomicBool) -> Vec<Line> {
    let started = Instant::now();
    let encode = lyrics::url_encode;
    let query = encode(&format!("{} {}", job.title, job.artist));
    let path = format!("/api/search/get/web?s={query}&type=1&offset=0&total=true&limit=5");
    if let Some(raw) = get("music.163.com", &path, job, epoch, started, allowed)
        && let Ok(songs) = JsonObject::Parse(&HSTRING::from(raw))
            .and_then(|j| j.GetNamedObject(&HSTRING::from("result")))
            .and_then(|j| j.GetNamedArray(&HSTRING::from("songs")))
    {
        for item in songs.into_iter().take(3) {
            let Some(id) = item
                .GetObject()
                .and_then(|o| o.GetNamedNumber(&HSTRING::from("id")))
                .ok()
                .filter(|n| n.is_finite() && *n > 0.)
            else {
                continue;
            };
            let path = format!("/api/song/lyric?os=pc&id={}&lv=-1&kv=-1&tv=-1", id as u64);
            if let Some(raw) = get("music.163.com", &path, job, epoch, started, allowed)
                && let Ok(lrc) = JsonObject::Parse(&HSTRING::from(raw))
                    .and_then(|j| j.GetNamedObject(&HSTRING::from("lrc")))
            {
                let lines = parse_field(&lrc, "lyric");
                if !lines.is_empty() {
                    return lines;
                }
            }
        }
    }
    for path in [
        format!(
            "/api/get?track_name={}&artist_name={}",
            encode(&job.title),
            encode(&job.artist)
        ),
        format!("/api/search?q={query}"),
    ] {
        if let Some(raw) = get("lrclib.net", &path, job, epoch, started, allowed) {
            if let Ok(o) = JsonObject::Parse(&HSTRING::from(&raw)) {
                let lines = parse_field(&o, "syncedLyrics");
                if !lines.is_empty() {
                    return lines;
                }
            } else if let Ok(array) = JsonArray::Parse(&HSTRING::from(raw)) {
                for v in array.into_iter().take(5) {
                    if let Ok(o) = v.GetObject() {
                        let lines = parse_field(&o, "syncedLyrics");
                        if !lines.is_empty() {
                            return lines;
                        }
                    }
                }
            }
        }
    }
    Vec::new()
}
// 编号：1：新增
// 主要修改内容：网易云搜索/LRC→LRCLIB 回退、系统 HTTPS、限量内存缓存及取消代次。
// 修改目的：默认同步歌词，关闭后不再发新请求，失败回歌手，无敏感日志。
// 完成后简述：固定主机/禁重定向/响应256KiB，单在途＋最新邮箱；网络绝不阻塞媒体/界面线程。
