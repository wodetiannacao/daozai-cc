//! 共享 GSMTC 服务：事件合并，歌词仅在下一句期限唤醒，硬件采样与媒体完全分离。
use super::{icons::Bitmap, lyrics_net, wake::Wake};
use daozai_cc_core::{
    config::Music,
    lyrics::{self, Line},
    runtime::Signal,
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::{
    Foundation::TypedEventHandler,
    Media::Control::*,
    Win32::{
        Media::Audio::{Endpoints::*, *},
        System::{Com::*, WinRT::*},
    },
    core::*,
};
const SESSION: u32 = 1;
const META: u32 = 2;
const PLAY: u32 = 4;
const TIME: u32 = 8;
const CONFIG: u32 = 16;
const AUDIO: u32 = 32;
const OUTPUT: u32 = 64;
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub epoch: u64,
    pub available: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub source: String,
    pub source_name: String,
    pub art: Option<Bitmap>,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub anchor: Instant,
    pub rate: f64,
    pub current: String,
    pub next: String,
    pub synced: bool,
    pub loading: bool,
    pub checked: bool,
    pub controls: [bool; 3],
    pub volume: Option<f32>,
    pub muted: bool,
}
impl Default for Snapshot {
    fn default() -> Self {
        Self {
            epoch: 0,
            available: false,
            playing: false,
            title: String::new(),
            artist: String::new(),
            source: String::new(),
            source_name: String::new(),
            art: None,
            position_ms: 0,
            duration_ms: 0,
            anchor: Instant::now(),
            rate: 1.,
            current: String::new(),
            next: String::new(),
            synced: false,
            loading: false,
            checked: false,
            controls: [false; 3],
            volume: None,
            muted: false,
        }
    }
}
impl Snapshot {
    pub fn position(&self) -> u64 {
        let ms = self.position_ms.saturating_add(if self.playing {
            (self.anchor.elapsed().as_millis() as f64 * self.rate.max(0.)) as u64
        } else {
            0
        });
        if self.duration_ms > 0 {
            ms.min(self.duration_ms)
        } else {
            ms
        }
    }
}
#[derive(Clone)]
pub enum Command {
    Media(u8),
    Volume(f32),
    Mute(bool),
}
struct State {
    config: Music,
    demand: bool,
    popup: bool,
    dirty: u32,
    commands: VecDeque<(u64, Command)>,
    snapshot: Snapshot,
    revision: u64,
    error: Option<&'static str>,
}
struct Shared {
    state: Mutex<State>,
    signal: Arc<Signal>,
    session_epoch: AtomicU64,
    wake: Wake,
    network: Arc<AtomicBool>,
}
impl Shared {
    fn notify(&self, bits: u32) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).dirty |= bits;
        self.signal.notify();
    }
    fn publish(&self, snapshot: &Snapshot) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let old = &state.snapshot;
        let visible_changed = old.epoch != snapshot.epoch
            || old.available != snapshot.available
            || old.playing != snapshot.playing
            || old.title != snapshot.title
            || old.artist != snapshot.artist
            || old.source != snapshot.source
            || old.source_name != snapshot.source_name
            || old.art != snapshot.art
            || old.current != snapshot.current
            || old.next != snapshot.next
            || old.synced != snapshot.synced
            || old.loading != snapshot.loading
            || old.checked != snapshot.checked
            || old.controls != snapshot.controls
            || old.volume != snapshot.volume
            || old.muted != snapshot.muted
            || old.rate != snapshot.rate
            || old.duration_ms != snapshot.duration_ms
            || old.position().abs_diff(snapshot.position()) > 250;
        state.snapshot = snapshot.clone();
        if visible_changed {
            state.revision = state.revision.wrapping_add(1);
            drop(state);
            self.wake.post();
        }
    }
    fn fail(&self, error: &'static str) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).error = Some(error);
        self.wake.post();
    }
}
pub struct Service {
    shared: Arc<Shared>,
    seen: u64,
}
impl Service {
    pub fn start(wake: Wake, config: Music) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                config,
                demand: false,
                popup: false,
                dirty: SESSION | CONFIG,
                commands: VecDeque::new(),
                snapshot: Snapshot::default(),
                revision: 0,
                error: None,
            }),
            signal: Arc::new(Signal::default()),
            session_epoch: AtomicU64::new(0),
            network: Arc::new(AtomicBool::new(false)),
            wake,
        });
        let worker = shared.clone();
        thread::spawn(move || run(worker));
        shared.signal.notify();
        Self { shared, seen: 0 }
    }
    pub fn configure(&self, config: &Music, demand: bool, popup: bool) {
        self.shared
            .network
            .store(config.lyrics_enabled && demand, Ordering::Release);
        let mut s = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.config != *config || s.demand != demand || s.popup != popup {
            s.config = config.clone();
            s.demand = demand;
            s.popup = popup;
            s.dirty |= CONFIG | SESSION | AUDIO;
            drop(s);
            self.shared.signal.notify();
        }
    }
    pub fn send(&self, epoch: u64, command: Command) -> bool {
        let mut s = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.commands.len() >= 8 {
            return false;
        }
        if matches!(command, Command::Volume(_)) {
            s.commands.retain(|(_, c)| !matches!(c, Command::Volume(_)));
        }
        s.commands.push_back((epoch, command));
        drop(s);
        self.shared.signal.notify();
        true
    }
    pub fn take(&mut self) -> (Option<Snapshot>, Option<&'static str>) {
        let mut s = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = if self.seen != s.revision {
            self.seen = s.revision;
            Some(s.snapshot.clone())
        } else {
            None
        };
        (snapshot, s.error.take())
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        self.shared.network.store(false, Ordering::Release);
        self.shared.signal.stop();
    }
}
struct Session {
    value: GlobalSystemMediaTransportControlsSession,
    tokens: [Option<i64>; 3],
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(t) = self.tokens[0] {
            let _ = self.value.RemoveMediaPropertiesChanged(t);
        }
        if let Some(t) = self.tokens[1] {
            let _ = self.value.RemovePlaybackInfoChanged(t);
        }
        if let Some(t) = self.tokens[2] {
            let _ = self.value.RemoveTimelinePropertiesChanged(t);
        }
    }
}
fn bind(
    value: GlobalSystemMediaTransportControlsSession,
    shared: &Arc<Shared>,
    epoch: u64,
) -> Session {
    macro_rules! handler {
        ($arg:ty,$bit:expr) => {{
            let state = Arc::downgrade(shared);
            TypedEventHandler::<GlobalSystemMediaTransportControlsSession, $arg>::new(
                move |_, _| {
                    if let Some(s) = state.upgrade()
                        && s.session_epoch.load(Ordering::Acquire) == epoch
                    {
                        s.notify($bit);
                    }
                    Ok(())
                },
            )
        }};
    }
    let tokens = [
        value
            .MediaPropertiesChanged(&handler!(MediaPropertiesChangedEventArgs, META | TIME))
            .ok(),
        value
            .PlaybackInfoChanged(&handler!(PlaybackInfoChangedEventArgs, PLAY | TIME))
            .ok(),
        value
            .TimelinePropertiesChanged(&handler!(TimelinePropertiesChangedEventArgs, TIME))
            .ok(),
    ];
    if tokens.iter().any(Option::is_none) {
        shared.fail("部分媒体事件订阅失败；此播放器的更新可能不完整");
    }
    Session { value, tokens }
}
fn pick(
    manager: &GlobalSystemMediaTransportControlsSessionManager,
) -> Option<GlobalSystemMediaTransportControlsSession> {
    let valid = |s: &GlobalSystemMediaTransportControlsSession| {
        s.GetPlaybackInfo()
            .and_then(|p| p.PlaybackStatus())
            .is_ok_and(|s| s != GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed)
    };
    if let Ok(current) = manager.GetCurrentSession()
        && valid(&current)
    {
        return Some(current);
    }
    let sessions = manager.GetSessions().ok()?;
    let mut fallback = None;
    for s in sessions.into_iter().take(32) {
        if !valid(&s) {
            continue;
        }
        if s.GetPlaybackInfo().and_then(|p| p.PlaybackStatus()).ok()
            == Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
        {
            return Some(s);
        }
        if fallback.is_none() {
            fallback = Some(s);
        }
    }
    fallback
}
fn read(s: &GlobalSystemMediaTransportControlsSession, next: &mut Snapshot, bits: u32) {
    if bits & (META | SESSION | CONFIG) != 0 {
        if let Ok(p) = s.TryGetMediaPropertiesAsync().and_then(|o| o.join()) {
            let title = p
                .Title()
                .unwrap_or_default()
                .to_string()
                .chars()
                .take(1000)
                .collect::<String>();
            let artist = p
                .Artist()
                .unwrap_or_default()
                .to_string()
                .chars()
                .take(500)
                .collect::<String>();
            if next.title != title || next.artist != artist || next.art.is_none() {
                next.art = p
                    .Thumbnail()
                    .and_then(super::icons::stream_image)
                    .ok()
                    .map(|i| i.fit(128));
            }
            next.title = title;
            next.artist = artist;
        } else {
            next.title.clear();
            next.artist.clear();
            next.art = None;
        }
        let source = s.SourceAppUserModelId().unwrap_or_default().to_string();
        if next.source != source || next.source_name.is_empty() {
            next.source_name =
                windows::ApplicationModel::AppInfo::GetFromAppUserModelId(&HSTRING::from(&source))
                    .and_then(|a| a.DisplayInfo())
                    .and_then(|d| d.DisplayName())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|_| {
                        source
                            .rsplit(['\\', '/'])
                            .next()
                            .unwrap_or(&source)
                            .trim_end_matches(".exe")
                            .to_owned()
                    });
        }
        next.source = source;
    }
    let playback = (bits & (META | PLAY | SESSION | CONFIG) != 0).then(|| s.GetPlaybackInfo());
    if let Some(Ok(info)) = playback.as_ref() {
        let status = info.PlaybackStatus().ok();
        next.playing =
            status == Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing);
        next.available = status
            .is_some_and(|s| s != GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed)
            && !next.title.trim().is_empty();
        next.rate = info
            .PlaybackRate()
            .and_then(|v| v.Value())
            .ok()
            .filter(|r| r.is_finite() && *r > 0. && *r < 16.)
            .unwrap_or(1.);
        if let Ok(c) = info.Controls() {
            next.controls = [
                c.IsPreviousEnabled().unwrap_or(false),
                c.IsPlayPauseToggleEnabled().unwrap_or(false)
                    || if next.playing {
                        c.IsPauseEnabled().unwrap_or(false)
                    } else {
                        c.IsPlayEnabled().unwrap_or(false)
                    },
                c.IsNextEnabled().unwrap_or(false),
            ];
        }
    }
    if matches!(playback, Some(Err(_))) {
        next.available = false;
        next.playing = false;
        next.controls = [false; 3];
    }
    if bits & (META | TIME | PLAY | SESSION | CONFIG) != 0
        && let Ok(t) = s.GetTimelineProperties()
    {
        let start = t.StartTime().map(|t| t.Duration).unwrap_or(0);
        let pos = t.Position().map(|t| t.Duration).unwrap_or(start);
        next.duration_ms =
            (t.EndTime().map(|t| t.Duration).unwrap_or(start) - start).max(0) as u64 / 10_000;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64
            + 11_644_473_600_000;
        let updated = t
            .LastUpdatedTime()
            .map(|t| t.UniversalTime / 10_000)
            .unwrap_or(now);
        let elapsed = if next.playing {
            now.saturating_sub(updated).clamp(0, 86_400_000) as f64 * next.rate
        } else {
            0.
        };
        next.position_ms = ((pos - start).max(0) as u64 / 10_000).saturating_add(elapsed as u64);
        next.anchor = Instant::now();
    }
    next.available &= !next.title.trim().is_empty();
}
#[implement(IAudioEndpointVolumeCallback)]
struct VolumeCallback(Arc<Shared>);
impl IAudioEndpointVolumeCallback_Impl for VolumeCallback_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        self.0.notify(AUDIO);
        Ok(())
    }
}
#[implement(IMMNotificationClient)]
struct OutputCallback(Arc<Shared>);
impl IMMNotificationClient_Impl for OutputCallback_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        self.0.notify(OUTPUT | AUDIO);
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        self.0.notify(OUTPUT | AUDIO);
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> Result<()> {
        if flow == eRender && role == eMultimedia {
            self.0.notify(OUTPUT | AUDIO);
        }
        Ok(())
    }
    fn OnPropertyValueChanged(
        &self,
        _: &PCWSTR,
        _: &windows::Win32::Foundation::PROPERTYKEY,
    ) -> Result<()> {
        Ok(())
    }
}
struct Audio {
    endpoint: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
    enumerator: IMMDeviceEnumerator,
    devices: IMMNotificationClient,
}
impl Audio {
    fn open(shared: &Arc<Shared>) -> Result<Self> {
        unsafe {
            let e: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
            let endpoint: IAudioEndpointVolume = e
                .GetDefaultAudioEndpoint(eRender, eMultimedia)?
                .Activate(CLSCTX_INPROC_SERVER, None)?;
            let callback: IAudioEndpointVolumeCallback = VolumeCallback(shared.clone()).into();
            endpoint.RegisterControlChangeNotify(&callback)?;
            let devices: IMMNotificationClient = OutputCallback(shared.clone()).into();
            if let Err(e) = e.RegisterEndpointNotificationCallback(&devices) {
                let _ = endpoint.UnregisterControlChangeNotify(&callback);
                return Err(e);
            }
            Ok(Self {
                endpoint,
                callback,
                enumerator: e,
                devices,
            })
        }
    }
}
impl Drop for Audio {
    fn drop(&mut self) {
        unsafe {
            let _ = self.endpoint.UnregisterControlChangeNotify(&self.callback);
            let _ = self
                .enumerator
                .UnregisterEndpointNotificationCallback(&self.devices);
        }
    }
}
fn run(shared: Arc<Shared>) {
    if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
        shared.fail("共享媒体服务初始化失败");
        return;
    }
    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .and_then(|o| o.join())
        .ok();
    let mut manager_tokens = [None, None];
    if let Some(m) = &manager {
        let state = Arc::downgrade(&shared);
        manager_tokens[0] = m
            .SessionsChanged(&TypedEventHandler::<
                GlobalSystemMediaTransportControlsSessionManager,
                SessionsChangedEventArgs,
            >::new(move |_, _| {
                if let Some(s) = state.upgrade() {
                    s.notify(SESSION);
                }
                Ok(())
            }))
            .ok();
        let state = Arc::downgrade(&shared);
        manager_tokens[1] = m
            .CurrentSessionChanged(&TypedEventHandler::<
                GlobalSystemMediaTransportControlsSessionManager,
                CurrentSessionChangedEventArgs,
            >::new(move |_, _| {
                if let Some(s) = state.upgrade() {
                    s.notify(SESSION);
                }
                Ok(())
            }))
            .ok();
        if manager_tokens.iter().any(Option::is_none) {
            shared.fail("系统未提供完整媒体会话事件；请重启本程序或检查系统媒体服务");
        }
    } else {
        shared.fail("无法访问 Windows 系统媒体会话");
    }
    let lyrics = lyrics_net::Worker::start(shared.signal.clone(), shared.network.clone());
    let mut session: Option<Session> = None;
    let mut next = Snapshot::default();
    let mut lines = Vec::<Line>::new();
    let mut track = String::new();
    let mut lyric_epoch = 0u64;
    let mut requested = String::new();
    let mut audio: Option<Audio> = None;
    let mut audio_attempted = false;
    let mut timeout = None;
    while shared.signal.wait(timeout) {
        let (mut bits, config, demand, popup, commands) = {
            let mut s = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            let bits = std::mem::take(&mut s.dirty);
            (
                bits,
                s.config.clone(),
                s.demand,
                s.popup,
                std::mem::take(&mut s.commands),
            )
        };
        timeout = None;
        if !demand {
            if session.take().is_some() {
                shared.session_epoch.fetch_add(1, Ordering::AcqRel);
            }
            audio = None;
            audio_attempted = false;
            lyric_epoch = lyric_epoch.wrapping_add(1);
            lyrics.cancel(lyric_epoch);
            lines.clear();
            track.clear();
            requested.clear();
            next = Snapshot::default();
            shared.publish(&next);
            continue;
        }
        if bits & (SESSION | CONFIG) != 0 {
            let selected = manager.as_ref().and_then(pick);
            if session.as_ref().map(|s| &s.value) != selected.as_ref() {
                drop(session.take());
                let epoch = shared
                    .session_epoch
                    .fetch_add(1, Ordering::AcqRel)
                    .wrapping_add(1);
                next = Snapshot {
                    epoch,
                    ..Default::default()
                };
                session = selected.map(|v| bind(v, &shared, epoch));
                bits |= META | PLAY | TIME;
            }
        }
        if bits & OUTPUT != 0 {
            audio = None;
            audio_attempted = false;
        }
        if !popup {
            audio_attempted = false;
        }
        if popup && audio.is_none() && !audio_attempted {
            audio_attempted = true;
            audio = Audio::open(&shared).ok();
            if audio.is_none() {
                next.volume = None;
                next.muted = false;
                if bits & (CONFIG | OUTPUT) != 0 {
                    shared.fail("当前声音输出不可访问，可重新打开控台或检查系统声音设置");
                }
            }
            bits |= AUDIO;
        } else if !popup {
            audio = None;
            next.volume = None;
        }
        for (epoch, command) in commands {
            let changed = if matches!(command, Command::Media(_)) {
                META | PLAY | TIME
            } else {
                AUDIO
            };
            let result = match command {
                Command::Media(action) if next.epoch == epoch => session
                    .as_ref()
                    .map(|s| {
                        if !next.controls.get(action as usize).copied().unwrap_or(false) {
                            return Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL));
                        }
                        match action {
                            0 => s.value.TrySkipPreviousAsync()?.join(),
                            1 => {
                                if s.value
                                    .GetPlaybackInfo()?
                                    .Controls()?
                                    .IsPlayPauseToggleEnabled()?
                                {
                                    s.value.TryTogglePlayPauseAsync()?.join()
                                } else if next.playing {
                                    s.value.TryPauseAsync()?.join()
                                } else {
                                    s.value.TryPlayAsync()?.join()
                                }
                            }
                            _ => s.value.TrySkipNextAsync()?.join(),
                        }
                        .and_then(|ok| {
                            if ok {
                                Ok(())
                            } else {
                                Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL))
                            }
                        })
                    })
                    .unwrap_or_else(|| {
                        Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL))
                    }),
                Command::Volume(value) => audio
                    .as_ref()
                    .map(|a| unsafe {
                        a.endpoint
                            .SetMasterVolumeLevelScalar(value.clamp(0., 1.), std::ptr::null())
                    })
                    .unwrap_or(Ok(())),
                Command::Mute(value) => audio
                    .as_ref()
                    .map(|a| unsafe { a.endpoint.SetMute(value, std::ptr::null()) })
                    .unwrap_or(Ok(())),
                _ => continue,
            };
            if result.is_err() {
                shared.fail("当前媒体操作失败或播放器不支持，请在播放器中操作");
            }
            bits |= changed;
        }
        if let Some(s) = &session {
            read(&s.value, &mut next, bits);
        } else {
            next = Snapshot::default();
        }
        if let Some(a) = &audio
            && bits & AUDIO != 0
        {
            unsafe {
                next.volume = a.endpoint.GetMasterVolumeLevelScalar().ok();
                next.muted = a.endpoint.GetMute().is_ok_and(|b| b.as_bool());
            }
        }
        {
            let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if !state.demand || state.dirty & (SESSION | CONFIG) != 0 {
                drop(state);
                shared.signal.notify();
                continue;
            }
        }
        let key = format!("{}\0{}\0{}", next.source, next.title, next.artist);
        if key != track || !config.lyrics_enabled || !next.available {
            lyric_epoch = lyric_epoch.wrapping_add(1);
            lyrics.cancel(lyric_epoch);
            lines.clear();
            requested.clear();
            track = key.clone();
            next.current.clear();
            next.next.clear();
            next.loading = false;
            next.synced = false;
            next.checked = !config.lyrics_enabled;
        }
        if config.lyrics_enabled && next.available && requested != key {
            requested = key.clone();
            next.loading = true;
            next.checked = false;
            lyrics.submit(lyrics_net::Request {
                epoch: lyric_epoch,
                key: key.clone(),
                title: next.title.clone(),
                artist: next.artist.clone(),
            });
        }
        if let Some(reply) = lyrics
            .result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            && reply.epoch == lyric_epoch
            && reply.key == track
        {
            lines = reply.lines;
            next.loading = false;
            next.checked = true;
            next.synced = !lines.is_empty();
        }
        let position = next.position();
        let (current, following) = lyrics::current(&lines, position);
        next.current = current;
        next.next = following;
        if next.playing && next.available && (next.duration_ms == 0 || position < next.duration_ms)
        {
            timeout = lyrics::next_delay(&lines, position, next.rate)
                .map(|ms| Duration::from_millis(ms.min(86_400_000)));
        }
        shared.publish(&next);
    }
    drop(session);
    drop(audio);
    drop(lyrics);
    if let Some(m) = manager {
        if let Some(t) = manager_tokens[0] {
            let _ = m.RemoveSessionsChanged(t);
        }
        if let Some(t) = manager_tokens[1] {
            let _ = m.RemoveCurrentSessionChanged(t);
        }
    }
    unsafe {
        RoUninitialize();
    }
}
// 编号：1：新增
// 主要修改内容：共享 GSMTC 五类事件订阅/解绑、代次控制、歌词期限和弹层音量事件。
// 修改目的：控制中心关闭后音乐仍工作，硬件采样不常驻；无520ms轮询和声波循环。
// 完成后简述：会话32/命令8/快照1/歌词邮箱1；无消费者时释放封面和端点，仅会话变化通知。
