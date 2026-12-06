//! 时间格式、随机 ID、私密文件写入等小工具。

use std::io::Write;
use std::path::Path;

use rand::RngCore;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

/// RFC 3339 UTC，毫秒精度，`Z` 结尾：`2026-09-28T12:00:00.000Z`（与服务端一致）。
pub fn fmt_time(t: OffsetDateTime) -> String {
    let t = t.to_offset(time::UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        t.year(),
        t.month() as u8,
        t.day(),
        t.hour(),
        t.minute(),
        t.second(),
        t.millisecond()
    )
}

pub fn fmt_ms(ms: i64) -> String {
    fmt_time(from_ms(ms))
}

pub fn from_ms(ms: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp_nanos(ms as i128 * 1_000_000).unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

pub fn parse_time_ms(s: &str) -> Option<i64> {
    let t = OffsetDateTime::parse(s, &Rfc3339).ok()?;
    Some((t.unix_timestamp_nanos() / 1_000_000) as i64)
}

pub fn system_ms() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

pub fn now_rfc3339() -> String {
    fmt_time(OffsetDateTime::now_utc())
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    rand::thread_rng().fill_bytes(&mut b);
    b
}

/// 小写 base32（`a-z2-7`）随机 ID，用于终端实例的访问路径 `/i/{id}/`。
pub fn random_id(len: usize) -> String {
    let s = data_encoding::BASE32_NOPAD.encode(&random_bytes::<16>()).to_ascii_lowercase();
    s[..len.min(s.len())].to_string()
}

pub fn random_secret() -> String {
    looklook_protocol::signing::b64(&random_bytes::<24>())
}

/// 写入只有当前用户可读写的文件（私钥、通道配置）：先写临时文件再改名。
pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    #[cfg(windows)]
    if let Err(e) = win_acl::restrict_owner_only(&tmp, false) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, path)
}

/// 把目录收紧到仅当前用户可访问（Unix `0700`；Windows 禁用继承并只给当前所有者完全控制）。
pub fn restrict_dir_private(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(windows)]
    {
        win_acl::restrict_owner_only(dir, true)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = dir;
        Ok(())
    }
}

#[cfg(windows)]
mod win_acl {
    use std::ffi::OsStr;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{
        CloseHandle, LocalFree, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, ERROR_SUCCESS, FALSE,
        HANDLE,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, ACL,
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    fn current_user_token_buf() -> io::Result<Vec<u8>> {
        unsafe {
            let mut token: HANDLE = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == FALSE {
                return Err(io::Error::last_os_error());
            }
            let mut needed: u32 = 0;
            GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed);
            let mut buf = vec![0u8; needed.max(64) as usize];
            let ok = GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                &mut needed,
            );
            CloseHandle(token);
            if ok == FALSE {
                return Err(io::Error::last_os_error());
            }
            Ok(buf)
        }
    }

    /// 禁用继承并把所有者与 DACL 设为仅当前用户拥有完全控制（`FA`），避免父目录里继承来的多余 ACE
    /// （如 `CodexSandboxUsers`、`Users`）导致 Windows OpenSSH 报 `UNPROTECTED PRIVATE KEY FILE`；
    /// 同时显式把所有者设为当前用户 SID，确保提权运行时写出的文件仍与当前用户一致且后续非提权也能访问。
    pub fn restrict_owner_only(path: &Path, is_dir: bool) -> io::Result<()> {
        let token_buf = current_user_token_buf()?;
        let path_w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            let user_sid = (*(token_buf.as_ptr() as *const TOKEN_USER)).User.Sid;
            let mut sid_wide: *mut u16 = null_mut();
            if ConvertSidToStringSidW(user_sid, &mut sid_wide) == FALSE {
                return Err(io::Error::last_os_error());
            }
            let mut len = 0usize;
            while *sid_wide.add(len) != 0 {
                len += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(sid_wide, len));
            LocalFree(sid_wide as _);

            let sddl = if is_dir {
                format!("D:P(A;OICI;FA;;;{sid})")
            } else {
                format!("D:P(A;;FA;;;{sid})")
            };
            let sddl_w: Vec<u16> = OsStr::new(&sddl).encode_wide().chain(Some(0)).collect();

            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_w.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            ) == FALSE
            {
                return Err(io::Error::last_os_error());
            }
            let mut dacl_present = FALSE;
            let mut dacl_defaulted = FALSE;
            let mut dacl: *mut ACL = null_mut();
            let ok = GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl, &mut dacl_defaulted);
            if ok == FALSE || dacl_present == FALSE || dacl.is_null() {
                let err = io::Error::last_os_error();
                LocalFree(sd as _);
                return Err(err);
            }
            let rc = SetNamedSecurityInfoW(
                path_w.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                user_sid,
                null_mut(),
                dacl as *const ACL,
                null(),
            );
            LocalFree(sd as _);
            if rc == ERROR_SUCCESS || rc == ERROR_INVALID_FUNCTION || rc == ERROR_NOT_SUPPORTED {
                Ok(())
            } else {
                Err(io::Error::from_raw_os_error(rc as i32))
            }
        }
    }
}

/// 本机名称，用作“电脑名称”的默认值。
pub fn host_name() -> String {
    hostname::get()
        .ok()
        .and_then(|h| h.into_string().ok())
        .map(|h| h.trim_end_matches(".local").to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "我的电脑".into())
}

/// 桌面环境才自动打开浏览器；systemd 服务、SSH 会话里不打开。
pub fn has_desktop() -> bool {
    if std::env::var_os("INVOCATION_ID").is_some() || std::env::var_os("SSH_CONNECTION").is_some() {
        return false;
    }
    cfg!(any(windows, target_os = "macos")) || std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// 用系统默认浏览器打开网址；成功返回 true。
pub fn open_url(url: &str) -> bool {
    let status = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).status()
    } else if cfg!(windows) {
        std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).status()
    } else {
        std::process::Command::new("xdg-open").arg(url).status()
    };
    matches!(status, Ok(s) if s.success())
}

/// 在系统文件管理器（访达 / 资源管理器 / 文件管理器）中显示并选中文件或文件夹；成功返回 true。
pub fn reveal_in_file_manager(path: &std::path::Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        matches!(std::process::Command::new("open").arg("-R").arg(path).status(), Ok(s) if s.success())
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // explorer.exe 打开窗口后常返回退出码 1，所以只看是否成功拉起
        let escaped = path.to_string_lossy().replace('"', "");
        std::process::Command::new("explorer").raw_arg(format!("/select,\"{escaped}\"")).spawn().is_ok()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Linux：先试 org.freedesktop.FileManager1.ShowItems 选中文件，不行再打开所在文件夹
        if let Ok(canon) = std::fs::canonicalize(path) {
            let uri = format!("file://{}", canon.to_string_lossy());
            let dbus = std::process::Command::new("dbus-send")
                .args([
                    "--session",
                    "--dest=org.freedesktop.FileManager1",
                    "--type=method_call",
                    "/org/freedesktop/FileManager1",
                    "org.freedesktop.FileManager1.ShowItems",
                    &format!("array:string:{uri}"),
                    "string:",
                ])
                .status();
            if matches!(dbus, Ok(s) if s.success()) {
                return true;
            }
        }
        let dir = if path.is_file() { path.parent().unwrap_or(path) } else { path };
        matches!(std::process::Command::new("xdg-open").arg(dir).status(), Ok(s) if s.success())
    }
}

/// 服务收尾完成后结束进程，不跑 C/C++ 的退出处理（atexit、全局对象析构）。
///
/// libdatachannel（`datachannel::preload` 提前初始化了）的线程池、OpenSSL 都是全局对象；`exit()` 在主线程析构它们时，
/// 后台线程（tokio、WebRTC）还在用，或者析构到还在运行的 `std::thread` 就 `std::terminate`，进程收到 SIGABRT / SIGSEGV。
/// macOS 关机、重启时退出走的就是这条路，下次登录弹出“Looklook 意外退出”。该收尾的（终端、通道）这时都已经做完了。
pub fn exit_now(code: i32) -> ! {
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    #[cfg(unix)]
    unsafe {
        libc::_exit(code)
    }
    #[cfg(not(unix))]
    std::process::exit(code)
}

/// 本机时间：（年，月，日，时，分，秒）。取不到本地时区时用 UTC。
#[cfg(unix)]
pub fn local_now() -> (i32, u32, u32, u32, u32, u32) {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return utc_now();
        }
        (tm.tm_year + 1900, tm.tm_mon as u32 + 1, tm.tm_mday as u32, tm.tm_hour as u32, tm.tm_min as u32, tm.tm_sec as u32)
    }
}

#[cfg(windows)]
pub fn local_now() -> (i32, u32, u32, u32, u32, u32) {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        ms: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(t: *mut SystemTime);
    }
    let mut t = SystemTime::default();
    unsafe { GetLocalTime(&mut t) };
    (t.year as i32, t.month as u32, t.day as u32, t.hour as u32, t.minute as u32, t.second as u32)
}

#[cfg_attr(windows, allow(dead_code))]
fn utc_now() -> (i32, u32, u32, u32, u32, u32) {
    let t = time::OffsetDateTime::now_utc();
    (t.year(), t.month() as u32, t.day() as u32, t.hour() as u32, t.minute() as u32, t.second() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_roundtrip() {
        let ms = 1_790_000_000_123;
        let s = fmt_ms(ms);
        assert!(s.ends_with(".123Z"));
        assert_eq!(parse_time_ms(&s), Some(ms));
        assert_eq!(parse_time_ms("2026-09-28T12:00:00.000Z").map(fmt_ms).as_deref(), Some("2026-09-28T12:00:00.000Z"));
    }

    #[test]
    fn ids() {
        let id = random_id(8);
        assert_eq!(id.len(), 8);
        assert!(id.chars().all(|c| c.is_ascii_lowercase() || ('2'..='7').contains(&c)));
    }

    #[test]
    fn private_file_and_dir() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("keys");
        std::fs::create_dir_all(&sub).unwrap();
        restrict_dir_private(&sub).unwrap();
        let file = sub.join("test-key");
        write_private(&file, b"secret-key").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"secret-key");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&sub).unwrap().permissions().mode() & 0o777, 0o700);
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_file(&file).unwrap();
    }
}

/// 某个时刻（Unix 毫秒）在本机时区里的（年，月，日，时，分，秒）。时区偏移按现在算（跨夏令时的那一小时可能差一点，只用来分日子）
pub fn local_at(ms: i64) -> (i32, u32, u32, u32, u32, u32) {
    let (y, mo, d, h, mi, s) = local_now();
    let now = system_ms();
    let local = time::Date::from_calendar_date(y, time::Month::try_from(mo as u8).unwrap_or(time::Month::January), d as u8)
        .ok()
        .and_then(|dt| dt.with_hms(h as u8, mi as u8, s as u8).ok())
        .map(|t| t.assume_utc().unix_timestamp() * 1000)
        .unwrap_or(now);
    // 偏移取整到分钟
    let offset = ((local - now) as f64 / 60_000.0).round() as i64 * 60_000;
    let t = from_ms(ms + offset);
    (t.year(), t.month() as u32, t.day() as u32, t.hour() as u32, t.minute() as u32, t.second() as u32)
}

/// 本机时区里某天零点的 Unix 毫秒（时区偏移按现在算，同 [`local_at`]）
pub fn local_ms(y: i32, mo: u32, d: u32) -> Option<i64> {
    let (ny, nmo, nd, h, mi, s) = local_now();
    let now = system_ms();
    let local_now = time::Date::from_calendar_date(ny, time::Month::try_from(nmo as u8).ok()?, nd as u8).ok()?.with_hms(h as u8, mi as u8, s as u8).ok()?.assume_utc().unix_timestamp() * 1000;
    let offset = ((local_now - now) as f64 / 60_000.0).round() as i64 * 60_000;
    let day = time::Date::from_calendar_date(y, time::Month::try_from(mo as u8).ok()?, d as u8).ok()?.midnight().assume_utc().unix_timestamp() * 1000;
    Some(day - offset)
}
