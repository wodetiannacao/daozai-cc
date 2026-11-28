//! 只复制用户通知库；SQLite 永远不打开源路径。私有 schema 不兼容时明确降级。
use super::{
    icons::{self, Bitmap},
    util::*,
};
use daozai_cc_core::{cache::Cache, notifications::Notice, runtime::Signal, toast_payload};
use std::{
    ffi::{CString, c_char, c_void},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::SystemTime,
};
use windows::{
    Data::Xml::Dom::{XmlDocument, XmlLoadSettings},
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{LibraryLoader::*, Threading::*},
        UI::Shell::*,
    },
    core::*,
};

fn failure(message: &str) -> Error {
    Error::new(E_FAIL, message)
}
fn io_error(_: std::io::Error) -> Error {
    failure("通知库快照访问失败（文件占用、权限或磁盘限制）")
}
fn source() -> Result<PathBuf> {
    Ok(known_folder(&FOLDERID_LocalAppData)?.join("Microsoft/Windows/Notifications"))
}

#[derive(Clone, PartialEq)]
struct Stamp(Vec<Option<(u64, SystemTime)>>);
fn stamp(root: &Path) -> Result<Stamp> {
    let mut files = Vec::with_capacity(3);
    for (name, limit) in [
        ("wpndatabase.db", 128 * 1024 * 1024),
        ("wpndatabase.db-wal", 128 * 1024 * 1024),
        ("wpndatabase.db-shm", 8 * 1024 * 1024),
    ] {
        match fs::metadata(root.join(name)) {
            Ok(meta) if meta.len() <= limit => {
                files.push(Some((meta.len(), meta.modified().map_err(io_error)?)))
            }
            Ok(_) => return Err(failure("通知库超过快照体积上限，已停止兜底读取")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !files.is_empty() => {
                files.push(None)
            }
            Err(e) => return Err(io_error(e)),
        }
    }
    Ok(Stamp(files))
}
struct Snapshot(PathBuf);
impl Snapshot {
    fn copy(root: &Path, expected: &Stamp) -> Result<Self> {
        let cache = known_folder(&FOLDERID_LocalAppData)?.join("DaozaiCC/notification-cache");
        fs::create_dir_all(&cache).map_err(io_error)?;
        // 仅清理本程序遗留、所属进程已不存在的快照目录，不触碰系统通知源。
        for entry in fs::read_dir(&cache).map_err(io_error)?.flatten().take(128) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(pid) = name
                .strip_prefix("snapshot-")
                .and_then(|p| p.parse::<u32>().ok())
            {
                unsafe {
                    if OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
                        .map(Handle)
                        .is_err()
                        && GetLastError() == ERROR_INVALID_PARAMETER
                    {
                        let _ = fs::remove_dir_all(entry.path());
                    }
                }
            }
        }
        let directory = cache.join(format!("snapshot-{}", std::process::id()));
        // 同一进程仅一个通知线程；清理本 PID 的上轮残留（包括 PID 重用），再建立全新快照。
        if directory.exists() {
            fs::remove_dir_all(&directory).map_err(io_error)?;
        }
        fs::create_dir(&directory).map_err(io_error)?;
        let snapshot = Self(directory);
        for (index, name) in ["wpndatabase.db", "wpndatabase.db-wal", "wpndatabase.db-shm"]
            .iter()
            .enumerate()
        {
            let Some((length, _)) = expected.0[index] else {
                continue;
            };
            use std::os::windows::fs::OpenOptionsExt;
            let mut input = fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
                .open(root.join(name))
                .map_err(io_error)?
                .take(length + 1);
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(snapshot.0.join(name))
                .map_err(io_error)?;
            if std::io::copy(&mut input, &mut output).map_err(io_error)? != length {
                return Err(failure("通知库复制时长度变化，等待下次文件事件重试"));
            }
            output.flush().map_err(io_error)?;
        }
        if stamp(root)? != *expected {
            return Err(failure("通知库复制时仍在更新，等待下次事件重试"));
        }
        Ok(snapshot)
    }
}
impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

type Db = *mut c_void;
type Open = unsafe extern "C" fn(*const c_char, *mut Db, i32, *const c_char) -> i32;
type Close = unsafe extern "C" fn(Db) -> i32;
type Prepare = unsafe extern "C" fn(Db, *const c_char, i32, *mut Db, *mut *const c_char) -> i32;
type Step = unsafe extern "C" fn(Db) -> i32;
type Int = unsafe extern "C" fn(Db, i32) -> i64;
type Blob = unsafe extern "C" fn(Db, i32) -> *const c_void;
type Bytes = unsafe extern "C" fn(Db, i32) -> i32;
struct Sqlite {
    module: HMODULE,
    open: Open,
    close: Close,
    prepare: Prepare,
    step: Step,
    finalize: Close,
    int: Int,
    blob: Blob,
    bytes: Bytes,
}
impl Sqlite {
    fn load() -> Result<Self> {
        unsafe {
            let module = LoadLibraryExW(w!("winsqlite3.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            // 仅加载 Windows 自带 DLL；任何符号缺失都释放，不回退搜索当前目录。
            let result = (|| {
                macro_rules! symbol {
                    ($name:literal, $ty:ty) => {
                        std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(
                            GetProcAddress(module, PCSTR(concat!($name, "\0").as_ptr()))
                                .ok_or_else(|| failure("系统 SQLite 缺少接口"))?,
                        )
                    };
                }
                Ok(Self {
                    module,
                    open: symbol!("sqlite3_open_v2", Open),
                    close: symbol!("sqlite3_close", Close),
                    prepare: symbol!("sqlite3_prepare_v2", Prepare),
                    step: symbol!("sqlite3_step", Step),
                    finalize: symbol!("sqlite3_finalize", Close),
                    int: symbol!("sqlite3_column_int64", Int),
                    blob: symbol!("sqlite3_column_blob", Blob),
                    bytes: symbol!("sqlite3_column_bytes", Bytes),
                })
            })();
            if result.is_err() {
                let _ = FreeLibrary(module);
            }
            result
        }
    }
    fn read(&self, snapshot: &Snapshot) -> Result<Vec<Notice>> {
        let name = CString::new(
            snapshot
                .0
                .join("wpndatabase.db")
                .to_string_lossy()
                .as_bytes(),
        )
        .map_err(|_| failure("快照路径无效"))?;
        unsafe {
            let mut db = std::ptr::null_mut();
            let status = (self.open)(
                name.as_ptr(),
                &mut db,
                1, /* SQLITE_OPEN_READONLY；不能 immutable，必须读取 WAL */
                std::ptr::null(),
            );
            let connection = Connection { api: self, db };
            if status != 0 || db.is_null() {
                return Err(failure("无法以只读方式打开通知快照/WAL"));
            }
            // 白名单只含 SELECT；不执行恢复、删除、更新或源库 checkpoint。
            let sql = c"SELECT n.Id, COALESCE(h.PrimaryId, ''), n.Payload, n.ArrivalTime FROM Notification n LEFT JOIN NotificationHandler h ON n.HandlerId=h.RecordId WHERE n.Type='toast' AND n.Payload IS NOT NULL AND length(n.Payload)<=65536 ORDER BY n.ArrivalTime DESC LIMIT 256";
            let mut stmt = std::ptr::null_mut();
            let status = (self.prepare)(db, sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut());
            let query = Query {
                connection: &connection,
                stmt,
            };
            if status != 0 || stmt.is_null() {
                return Err(failure("通知库 schema 不兼容，已停用本次兜底读取"));
            }
            let mut notices = Vec::with_capacity(256);
            loop {
                match (self.step)(stmt) {
                    101 => break, // SQLITE_DONE
                    100 => {}
                    _ => return Err(failure("通知快照不一致或查询失败，等待后续事件重试")),
                }
                let Some(payload) = query.column(2, toast_payload::MAX_PAYLOAD) else {
                    continue;
                };
                let Some(xml) = toast_payload::decode(payload) else {
                    continue;
                };
                let Ok((title, body)) = parse_xml(&xml) else {
                    continue;
                };
                let app_id = query
                    .column(1, 4096)
                    .and_then(|b| std::str::from_utf8(b).ok())
                    .unwrap_or("")
                    .to_owned();
                let row = (self.int)(stmt, 0);
                if row < 0 {
                    continue;
                }
                notices.push(Notice {
                    id: row as u64,
                    app_name: toast_payload::fallback_name(&app_id),
                    app_id,
                    title,
                    body,
                    created: (self.int)(stmt, 3),
                });
            }
            Ok(notices)
        }
    }
}
impl Drop for Sqlite {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.module);
        }
    }
}
struct Connection<'a> {
    api: &'a Sqlite,
    db: Db,
}
impl Drop for Connection<'_> {
    fn drop(&mut self) {
        if !self.db.is_null() {
            unsafe {
                (self.api.close)(self.db);
            }
        }
    }
}
struct Query<'a> {
    connection: &'a Connection<'a>,
    stmt: Db,
}
impl Query<'_> {
    unsafe fn column(&self, index: i32, maximum: usize) -> Option<&[u8]> {
        let api = self.connection.api;
        let length = (api.bytes)(self.stmt, index);
        let data = (api.blob)(self.stmt, index);
        if length <= 0 || length as usize > maximum || data.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(
            data as *const u8,
            length as usize,
        ))
    }
}
impl Drop for Query<'_> {
    fn drop(&mut self) {
        if !self.stmt.is_null() {
            unsafe {
                (self.connection.api.finalize)(self.stmt);
            }
        }
    }
}

pub fn parse_xml(xml: &str) -> Result<(String, String)> {
    let settings = XmlLoadSettings::new()?;
    settings.SetProhibitDtd(true)?;
    settings.SetResolveExternals(false)?;
    settings.SetMaxElementDepth(32)?;
    let document = XmlDocument::new()?;
    document.LoadXmlWithSettings(&HSTRING::from(xml), &settings)?;
    let nodes = document.SelectNodes(&HSTRING::from(
        "//*[local-name()='binding']/*[local-name()='text']",
    ))?;
    let mut text = Vec::new();
    for index in 0..nodes.Length()?.min(8) {
        let value = nodes.Item(index)?.InnerText()?.to_string();
        let value: String = value.trim().chars().take(1000).collect();
        if !value.is_empty() {
            text.push(value);
        }
    }
    let Some(title) = text.first() else {
        return Err(failure("通知没有可显示文本"));
    };
    Ok((
        title.chars().take(200).collect(),
        text.iter()
            .skip(1)
            .cloned()
            .collect::<Vec<_>>()
            .join(" · ")
            .chars()
            .take(1000)
            .collect(),
    ))
}
fn app_name(id: &str) -> String {
    if id.is_empty() {
        return toast_payload::fallback_name(id);
    }
    unsafe {
        let name = wide(&format!("shell:AppsFolder\\{id}"));
        if let Ok(item) =
            SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(name.as_ptr()), None)
            && let Ok(value) = item.GetDisplayName(SIGDN_NORMALDISPLAY)
        {
            let text = value.to_string();
            windows::Win32::System::Com::CoTaskMemFree(Some(value.0 as _));
            if let Ok(text) = text {
                return text.chars().take(200).collect();
            }
        }
    }
    toast_payload::fallback_name(id)
}
pub struct Reader {
    api: Option<Sqlite>,
    stamp: Option<Stamp>,
    notices: Vec<Notice>,
    names: Cache<String, String>,
}
impl Default for Reader {
    fn default() -> Self {
        Self {
            api: None,
            stamp: None,
            notices: Vec::new(),
            names: Cache::new(64, 32 * 1024),
        }
    }
}
impl Reader {
    pub fn invalidate_snapshot(&mut self) {
        self.stamp = None;
    }
    pub fn clear(&mut self) {
        self.stamp = None;
        self.notices.clear();
        self.names.clear();
    }
    pub fn read(
        &mut self,
        logos: &mut Cache<String, Bitmap>,
        wanted: &[String],
        changed: &mut bool,
        previous: Option<&[Notice]>,
    ) -> Result<Vec<Notice>> {
        let root = source()?;
        let current = stamp(&root)?;
        if self.stamp.as_ref() != Some(&current) {
            if self.api.is_none() {
                self.api = Some(Sqlite::load()?);
            }
            let snapshot = Snapshot::copy(&root, &current)?;
            let notices = self.api.as_ref().unwrap().read(&snapshot)?;
            drop(snapshot);
            self.notices = notices;
            let mut fetched = 0;
            for notice in &mut self.notices {
                if let Some(name) = self.names.get(&notice.app_id) {
                    notice.app_name.clone_from(name);
                } else if fetched < 32 {
                    let name = app_name(&notice.app_id);
                    self.names
                        .insert(notice.app_id.clone(), name.clone(), name.len());
                    notice.app_name = name;
                    fetched += 1;
                }
            }
            self.stamp = Some(current);
        }
        // 单次最多提取五个来源；缓存命中不重复调用 Shell，不从 XML 路径加载任意文件。
        let mut attempts = Vec::with_capacity(5);
        for notice in self
            .notices
            .iter()
            .filter(|notice| wanted.contains(&notice.app_id))
            .chain(self.notices.iter().filter(|notice| {
                previous.is_some_and(|old| {
                    !old.iter().any(|n| {
                        n.id == notice.id
                            && n.created == notice.created
                            && n.app_id == notice.app_id
                    })
                })
            }))
        {
            if attempts.len() >= 5 {
                break;
            }
            if !attempts.contains(&notice.app_id) && logos.get(&notice.app_id).is_none() {
                attempts.push(notice.app_id.clone());
                if let Some(image) = icons::application_icon(&notice.app_id, 128) {
                    let cost = image.bgra.len();
                    logos.insert(notice.app_id.clone(), image, cost);
                    *changed = true;
                }
            }
        }
        Ok(self.notices.clone())
    }
}

struct Control {
    event: isize,
    enabled: AtomicBool,
    stopped: AtomicBool,
    healthy: AtomicBool,
}
impl Drop for Control {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(HANDLE(self.event as _));
        }
    }
}
pub struct Watcher {
    control: Arc<Control>,
    worker: Option<thread::JoinHandle<()>>,
}
struct Change(HANDLE);
impl Drop for Change {
    fn drop(&mut self) {
        unsafe {
            let _ = FindCloseChangeNotification(self.0);
        }
    }
}
impl Watcher {
    pub fn start(signal: Arc<Signal>) -> Result<Self> {
        let event = unsafe { CreateEventW(None, false, false, None)? };
        let control = Arc::new(Control {
            event: event.0 as isize,
            enabled: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            healthy: AtomicBool::new(false),
        });
        let state = control.clone();
        let worker = thread::spawn(move || {
            let wake = HANDLE(state.event as _);
            let mut watch = None;
            loop {
                if state.stopped.load(Ordering::Acquire) {
                    break;
                }
                if !state.enabled.load(Ordering::Acquire) {
                    watch = None;
                } else if watch.is_none() {
                    watch = source()
                        .ok()
                        .and_then(|root| unsafe {
                            FindFirstChangeNotificationW(
                                PCWSTR(wide(&root.to_string_lossy()).as_ptr()),
                                false,
                                FILE_NOTIFY_CHANGE_FILE_NAME
                                    | FILE_NOTIFY_CHANGE_SIZE
                                    | FILE_NOTIFY_CHANGE_LAST_WRITE,
                            )
                            .ok()
                        })
                        .map(Change);
                }
                state.healthy.store(watch.is_some(), Ordering::Release);
                let handles = watch
                    .as_ref()
                    .map(|watch| vec![wake, watch.0])
                    .unwrap_or_else(|| vec![wake]);
                let timeout = if watch.is_none() && state.enabled.load(Ordering::Acquire) {
                    30_000
                } else {
                    INFINITE
                };
                let result = unsafe { WaitForMultipleObjects(&handles, false, timeout) };
                if result == WAIT_OBJECT_0 {
                    continue;
                }
                if result == WAIT_TIMEOUT {
                    signal.notify();
                    continue;
                }
                if result == WAIT_EVENT(WAIT_OBJECT_0.0 + 1) {
                    if let Some(change) = &watch
                        && unsafe { FindNextChangeNotification(change.0) }.is_err()
                    {
                        watch = None;
                    }
                    signal.notify();
                    // 有真实文件事件才进入250ms 合并窗口；控制/停止能立刻打断，不常驻唤醒。
                    unsafe {
                        WaitForSingleObject(wake, 250);
                    }
                } else {
                    break;
                }
            }
            state.healthy.store(false, Ordering::Release);
        });
        Ok(Self {
            control,
            worker: Some(worker),
        })
    }
    pub fn enable(&self, enabled: bool) {
        if self.control.enabled.swap(enabled, Ordering::AcqRel) != enabled {
            unsafe {
                let _ = SetEvent(HANDLE(self.control.event as _));
            }
        }
    }
    pub fn healthy(&self) -> bool {
        self.control.healthy.load(Ordering::Acquire)
    }
}
impl Drop for Watcher {
    fn drop(&mut self) {
        self.control.stopped.store(true, Ordering::Release);
        unsafe {
            let _ = SetEvent(HANDLE(self.control.event as _));
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

// 编号：1：新增
// 主要修改内容：通知库/日志一致性检查、限量自有快照、系统 winsqlite3 只读 SELECT、受限 XML 与真实图标回退。
// 修改目的：无应用身份时仍可读取系统通知，不修改源库、不删除系统通知。
// 完成后简述：文件事件阻塞等待并合并一秒，暂停卸载监视；读取上限 256 条/64KiB 载荷，快照随作用域清理。

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::WinRT::*;
    #[test]
    fn windows_xml_and_readonly_wal_snapshot() {
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED).unwrap();
        }
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe {
                    RoUninitialize();
                }
            }
        }
        let _apartment = Apartment;
        assert_eq!(parse_xml("<toast><visual><binding template='ToastGeneric'><text>A &amp; B</text><text><![CDATA[正文<详情>]]></text><text>第二段😀</text></binding></visual></toast>").unwrap(), ("A & B".into(), "正文<详情> · 第二段😀".into()));
        assert!(parse_xml("<!DOCTYPE toast [<!ENTITY x '外部'>]><toast><binding><text>&x;</text></binding></toast>").is_err());
        let fixture = known_folder(&FOLDERID_LocalAppData)
            .unwrap()
            .join(format!("DaozaiCC/test-wpn-{}", std::process::id()));
        fs::create_dir_all(&fixture).unwrap();
        let cleanup = Snapshot(fixture.clone());
        let api = Sqlite::load().unwrap();
        let path =
            CString::new(fixture.join("wpndatabase.db").to_string_lossy().as_bytes()).unwrap();
        let mut raw = std::ptr::null_mut();
        assert_eq!(
            unsafe { (api.open)(path.as_ptr(), &mut raw, 6, std::ptr::null()) },
            0
        );
        let connection = Connection { api: &api, db: raw };
        let run = |sql: &str| {
            let sql = CString::new(sql).unwrap();
            let mut stmt = std::ptr::null_mut();
            assert_eq!(
                unsafe { (api.prepare)(raw, sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut()) },
                0
            );
            let _query = Query {
                connection: &connection,
                stmt,
            };
            loop {
                match unsafe { (api.step)(stmt) } {
                    100 => {}
                    101 => break,
                    value => panic!("fixture SQL failed: {value}"),
                }
            }
        };
        run("PRAGMA journal_mode=WAL");
        run("CREATE TABLE NotificationHandler(RecordId INTEGER PRIMARY KEY, PrimaryId TEXT)");
        run(
            "CREATE TABLE Notification(Id INTEGER PRIMARY KEY, HandlerId INTEGER, Type TEXT, Payload BLOB, ArrivalTime INTEGER)",
        );
        run("INSERT INTO NotificationHandler VALUES(1, 'example.app')");
        run(
            "INSERT INTO Notification VALUES(4294967298, 1, 'toast', '<toast><visual><binding><text>WAL新消息</text><text>快照正文</text></binding></visual></toast>', 133000000000000000)",
        );
        let original_db = fs::read(fixture.join("wpndatabase.db")).unwrap();
        let original_wal = fs::read(fixture.join("wpndatabase.db-wal")).unwrap();
        {
            let snapshot = Snapshot::copy(&fixture, &stamp(&fixture).unwrap()).unwrap();
            assert!(snapshot.0.join("wpndatabase.db-wal").exists());
            let notices = api.read(&snapshot).unwrap();
            assert_eq!(notices.len(), 1);
            assert_eq!(notices[0].id, 4294967298);
            assert_eq!(notices[0].title, "WAL新消息");
            assert_eq!(notices[0].body, "快照正文");
            let snapshot_path = CString::new(
                snapshot
                    .0
                    .join("wpndatabase.db")
                    .to_string_lossy()
                    .as_bytes(),
            )
            .unwrap();
            let mut db = std::ptr::null_mut();
            assert_eq!(
                unsafe { (api.open)(snapshot_path.as_ptr(), &mut db, 1, std::ptr::null()) },
                0
            );
            let readonly = Connection { api: &api, db };
            let mut stmt = std::ptr::null_mut();
            assert_eq!(
                unsafe {
                    (api.prepare)(
                        db,
                        c"DELETE FROM Notification".as_ptr(),
                        -1,
                        &mut stmt,
                        std::ptr::null_mut(),
                    )
                },
                0
            );
            let statement = Query {
                connection: &readonly,
                stmt,
            };
            assert_eq!(unsafe { (api.step)(statement.stmt) } & 255, 8); // SQLITE_READONLY
        }
        assert_eq!(
            fs::read(fixture.join("wpndatabase.db")).unwrap(),
            original_db
        );
        assert_eq!(
            fs::read(fixture.join("wpndatabase.db-wal")).unwrap(),
            original_wal
        );
        let old = stamp(&fixture).unwrap();
        run("INSERT INTO Notification VALUES(3, 1, 'toast', '<toast/>', 1)");
        assert!(Snapshot::copy(&fixture, &old).is_err());
        drop(connection);
        drop(cleanup);
        assert!(!fixture.exists());
    }
}

// 编号：2：新增
// 主要修改内容：Windows 专项测试覆盖系统 XML、实体限制、含 WAL 快照、新消息/64 位 ID、只读拒写和源文件保持。
// 修改目的：Windows CI 使用合成库验证真实系统 API，无需用户通知权限或读取真实通知库。
// 完成后简述：Linux 仅做类型检查，此测试必须在 Windows runner/本机运行；测试文件只在用户自有测试目录。

// 编号：3：修改
// 主要修改内容：目录事件合并窗口缩短为 250ms。
// 修改目的：减少横幅等待，仍用阻塞事件而不是轮询。
// 完成后简述：只读快照、缓存和暂停策略不变。
