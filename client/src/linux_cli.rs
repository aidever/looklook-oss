//! Linux service management. A data directory identifies one instance, even
//! when several users or containers run the same executable.
use super::{paths, Cmd};
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    io::{self, IsTerminal, Write},
    net::SocketAddr,
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

struct Target {
    home: PathBuf,
    prefix: PathBuf,
    unit: PathBuf,
    system: bool,
    managed: bool,
}

impl Target {
    fn detect(home: &Option<PathBuf>) -> Result<Self> {
        let user = dirs::home_dir().context("HOME unavailable")?;
        let default = paths::default_home().context("Set LOOKLOOK_HOME")?;
        let home = home.clone().unwrap_or_else(|| default.clone());
        ensure!(!home.as_os_str().is_empty(), "Empty --home");
        let system = super::platform::is_root();
        let prefix = if system {
            PathBuf::from("/opt/looklook")
        } else {
            user.join(".local/lib/looklook")
        };
        let unit = if system {
            PathBuf::from("/etc/systemd/system/looklook.service")
        } else {
            user.join(".config/systemd/user/looklook.service")
        };
        let managed =
            home == default && unit.is_file() && Path::new("/run/systemd/system").is_dir();
        if !system
            && home == default
            && !managed
            && Path::new("/etc/systemd/system/looklook.service").is_file()
            && !home.join("run/endpoint").exists()
            && !prefix.join("looklook").exists()
        {
            bail!("检测到系统服务，请用安装账户管理 / System service detected: sudo /usr/local/bin/looklook status");
        }
        Ok(Self {
            home,
            prefix,
            unit,
            system,
            managed,
        })
    }

    fn describe(&self) -> Result<()> {
        let mode = if self.managed {
            if self.system {
                "系统服务 / systemd system"
            } else {
                "用户服务 / systemd user"
            }
        } else if Path::new("/.dockerenv").exists() || Path::new("/run/.containerenv").exists() {
            "容器 / container"
        } else {
            "独立进程 / standalone"
        };
        let uid = unsafe { libc::geteuid() };
        let user = fs::read_to_string("/etc/passwd")
            .unwrap_or_default()
            .lines()
            .find(|l| l.split(':').nth(2).and_then(|n| n.parse::<u32>().ok()) == Some(uid))
            .and_then(|l| l.split(':').next())
            .unwrap_or("-")
            .to_owned();
        let exe = super::versions::entry().unwrap_or(std::env::current_exe()?);
        println!("管理方式 / Mode: {mode}\n本机用户 / User: {user} (uid={uid})\n程序 / Program: {}\n数据目录 / Data: {}", exe.display(), self.home.display());
        Ok(())
    }

    fn systemctl(&self, args: &[&str]) -> Command {
        let mut c = Command::new("systemctl");
        if !self.system {
            c.arg("--user");
        }
        c.args(args).arg("looklook.service");
        c
    }

    fn service_action(&self, action: &str) -> Result<()> {
        ensure!(
            self.systemctl(&[action]).status()?.success(),
            "systemctl {action} failed"
        );
        Ok(())
    }

    // Avoid signalling a PID supplied by a stale endpoint or another HTTP server.
    fn owner(&self) -> Result<Option<i32>> {
        // A process can release its lock between try_lock and reading /proc.
        // Only retry the read, never a signal or a service operation.
        for _ in 0..2 {
            if let Ok(owner) = self.read_owner() {
                return Ok(owner);
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        self.read_owner()
    }

    fn read_owner(&self) -> Result<Option<i32>> {
        let lock = match fs::File::open(self.home.join("run/lock")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            f => f?,
        };
        match lock.try_lock() {
            Ok(()) => return Ok(None),
            Err(fs::TryLockError::WouldBlock) => (),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        let m = lock.metadata()?;
        let key = format!(
            "{:02x}:{:02x}:{}",
            libc::major(m.dev()),
            libc::minor(m.dev()),
            m.ino()
        );
        let pid = fs::read_to_string("/proc/locks")?
            .lines()
            .find_map(|line| {
                let mut f = line.split_whitespace();
                if f.nth(1)? != "FLOCK" {
                    return None;
                }
                let pid = f.nth(2)?.parse::<i32>().ok()?;
                (f.next()? == key && pid > 0).then_some(pid)
            })
            .context("无法确认实例锁持有者 / Cannot identify the instance lock holder")?;
        let proc = PathBuf::from(format!("/proc/{pid}"));
        ensure!(
            proc.metadata()?.uid() == unsafe { libc::geteuid() },
            "实例属于其他用户 / Instance belongs to another user"
        );
        let exe = fs::read_link(proc.join("exe"))?;
        ensure!(
            matches!(
                exe.file_name().and_then(|s| s.to_str()),
                Some("looklook" | "looklook (deleted)")
            ),
            "实例锁由其他程序持有 / Unexpected lock holder"
        );
        Ok(Some(pid))
    }

    async fn checked_status(&self, listen: SocketAddr) -> Result<serde_json::Value> {
        let pid = self.owner()?.context(super::NOT_RUNNING)?;
        let addr =
            fs::read_to_string(self.home.join("run/endpoint")).context("Missing run/endpoint")?;
        let _: SocketAddr = addr.trim().parse().context("Invalid run/endpoint")?;
        let v = tokio::time::timeout(
            Duration::from_secs(3),
            super::call(&Some(self.home.clone()), listen, "GET", "/api/status", None),
        )
        .await??;
        ensure!(
            v["pid"].as_i64() == Some(pid as i64) && v["capabilities"].is_object(),
            "本机接口与实例不匹配 / Endpoint belongs to a different instance"
        );
        Ok(v)
    }

    async fn ready(&self, listen: SocketAddr) -> Result<()> {
        let v = self.checked_status(listen).await?;
        println!(
            "本机接口 / Endpoint: {} (PID {})",
            fs::read_to_string(self.home.join("run/endpoint"))?.trim(),
            v["pid"]
        );
        println!(
            "运行正常 / Running: {}",
            v["version"].as_str().unwrap_or("-")
        );
        if let Some(s) = v["relay"]["state"].as_str() {
            println!("远程连接 / Remote access: {s}");
        }
        Ok(())
    }

    async fn start(&self, listen: Option<SocketAddr>) -> Result<()> {
        let addr = listen.unwrap_or(super::listen::DEFAULT);
        if self.owner()?.is_some() {
            return self.ready(addr).await;
        }
        let mut child = if self.managed {
            ensure!(
                listen.is_none(),
                "systemd 使用服务配置中的地址 / Remove --listen for systemd"
            );
            self.service_action("start")?;
            None
        } else {
            let mut cmd = Command::new(std::env::current_exe()?);
            cmd.arg("--home").arg(&self.home);
            if let Some(addr) = listen {
                cmd.arg("--listen").arg(addr.to_string());
            }
            cmd.args(["run", "--no-browser"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setsid() < 0 {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(())
                    }
                });
            }
            Some(cmd.spawn()?)
        };
        // Cold starts can spend tens of seconds reading the binary and recovering sessions.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
        let mut next_notice = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Some(c) = &mut child {
                if let Some(status) = c.try_wait()? {
                    bail!("启动进程已退出 / Client exited ({status}): looklook logs");
                }
            }
            if self.home.join("run/endpoint").is_file() && self.ready(addr).await.is_ok() {
                return Ok(());
            }
            if tokio::time::Instant::now() >= next_notice {
                eprintln!("正在等待本机接口就绪 / Waiting for the local API: looklook logs");
                next_notice += Duration::from_secs(15);
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        bail!("启动后尚未就绪 / Not ready: looklook doctor · looklook logs")
    }

    fn stop(&self) -> Result<()> {
        if self.managed {
            if let Some(pid) = self.owner()? {
                let main = self
                    .systemctl(&["show", "-p", "MainPID", "--value"])
                    .output()?;
                ensure!(
                    main.status.success()
                        && String::from_utf8_lossy(&main.stdout)
                            .trim()
                            .parse::<i32>()?
                            == pid,
                    "服务和实例不匹配 / Service PID does not match the selected instance"
                );
            }
            self.service_action("stop")?;
        } else if let Some(pid) = self.owner()? {
            ensure!(
                pid != 1,
                "这是容器主进程，请从宿主机停止容器 / Stop the container from its host"
            );
            use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
            if fd < 0 {
                return Err(io::Error::last_os_error()).context("pidfd_open");
            }
            let handle = unsafe { OwnedFd::from_raw_fd(fd as i32) };
            ensure!(self.owner()? == Some(pid), "实例已变化 / Instance changed");
            if unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    handle.as_raw_fd(),
                    libc::SIGTERM,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                )
            } < 0
            {
                return Err(io::Error::last_os_error()).context("SIGTERM");
            }
        }
        for _ in 0..100 {
            if self.owner()?.is_none() {
                println!("已停止 / Stopped");
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("仍在运行 / Still running: looklook logs")
    }

    fn logs(&self, follow: bool, lines: u32) -> Result<()> {
        if self.managed {
            let mut c = Command::new("journalctl");
            if !self.system {
                c.arg("--user");
            }
            c.args([
                "--no-pager",
                "-u",
                "looklook.service",
                "-n",
                &lines.to_string(),
            ]);
            if follow {
                c.arg("-f");
            }
            return Err(c.exec().into());
        }
        let log = fs::read_dir(self.home.join("logs"))
            .context("没有日志 / No logs")?
            .filter_map(Result::ok)
            .filter(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                name.starts_with("looklook.") && name.ends_with(".log") && e.path().is_file()
            })
            .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
            .context("没有日志 / No logs")?;
        let mut c = Command::new("tail");
        if follow {
            c.arg("-f");
        }
        Err(c
            .args(["-n", &lines.to_string()])
            .arg(log.path())
            .exec()
            .into())
    }

    fn uninstall(&self, purge: bool) -> Result<()> {
        let user = dirs::home_dir().context("Missing HOME")?;
        let link = if self.system {
            PathBuf::from("/usr/local/bin/looklook")
        } else {
            user.join(".local/bin/looklook")
        };
        let exe = self.prefix.join("looklook");
        let current = std::env::current_exe()?;
        ensure!(self.home == paths::default_home().context("Missing data directory")? &&
            self.prefix.join("uninstall.sh").is_file() && !self.prefix.is_symlink() &&
            fs::read_link(&link).ok().as_ref() == Some(&exe) &&
            (current == exe || super::versions::entry().as_ref() == Some(&exe)
                || current.starts_with(self.home.join("versions"))),
            "仅支持当前用户的标准安装，请检查安装目录和用户 / Check installation path and user; only standard installs are supported");
        ensure!(
            !self.home.is_symlink()
                && self.home.is_absolute()
                && !self.home.starts_with(&self.prefix)
                && !self.prefix.starts_with(&self.home),
            "请检查数据目录 / Unsafe data directory"
        );
        if self.unit.exists() {
            ensure!(
                self.managed
                    && fs::read_to_string(&self.unit)?
                        .lines()
                        .any(|l| l == format!("ExecStart={} run --no-browser", exe.display())),
                "服务配置与安装不符 / Service does not match installation"
            );
        }
        if purge {
            ensure!(
                self.home == user.join(".local/share/looklook")
                    && self.home.join("looklook.db").is_file()
                    && self.home.canonicalize()? == self.home,
                "只支持清除默认数据目录 / Purge requires a standard data directory"
            );
            // Refuse to remove a tree containing mounted volumes.
            let mounts = fs::read_to_string("/proc/self/mountinfo")?;
            for field in mounts.lines().filter_map(|l| l.split_whitespace().nth(4)) {
                let path = field
                    .replace(r"\040", " ")
                    .replace(r"\011", "\t")
                    .replace(r"\012", "\n")
                    .replace(r"\134", "\\");
                ensure!(
                    !Path::new(&path).starts_with(&self.home),
                    "请先检查挂载卷 / Mounted volume: {path}"
                );
            }

            ensure!(
                io::stdin().is_terminal(),
                "请在交互终端确认 / Interactive confirmation required"
            );
            eprint!(
                "将永久删除登录信息、设置和本地记录 / Permanently delete {}. 输入 / Type DELETE: ",
                self.home.display()
            );
            io::stderr().flush()?;
            let mut reply = String::new();
            io::stdin().read_line(&mut reply)?;
            ensure!(reply.trim() == "DELETE", "已取消 / Cancelled");
        }
        self.stop()?;
        if self.managed {
            self.service_action("disable")?;
            fs::remove_file(&self.unit)?;
            let mut c = Command::new("systemctl");
            if !self.system {
                c.arg("--user");
            }
            ensure!(
                c.arg("daemon-reload").status()?.success(),
                "systemctl daemon-reload failed"
            );
        }
        // Use the matching installer's cleanup rules. Older installations
        // predate automatic shell integration and have no helper.
        let completions = self.prefix.join("completions-linux.sh");
        if completions.is_file() {
            ensure!(
                Command::new("/bin/sh")
                    .arg(completions)
                    .arg("remove")
                    .arg(&self.prefix)
                    .status()?
                    .success(),
                "无法清理命令补全 / Could not remove shell completions"
            );
        }
        if purge {
            fs::remove_dir_all(&self.home)?;
        } else {
            for dir in ["versions", "bin"] {
                let path = self.home.join(dir);
                if path.try_exists()? {
                    fs::remove_dir_all(path)?;
                }
            }
            println!("数据已保留 / Data kept: {}", self.home.display());
        }
        fs::remove_file(link)?;
        fs::remove_dir_all(&self.prefix)?;
        println!("已卸载 / Uninstalled");
        Ok(())
    }
}

pub async fn status(home: &Option<PathBuf>, listen: SocketAddr) -> Result<serde_json::Value> {
    let t = Target::detect(home)?;
    t.describe()?;
    t.checked_status(listen).await
}

pub async fn manage(cmd: Cmd, home: Option<PathBuf>, listen: Option<SocketAddr>) -> Result<()> {
    let t = Target::detect(&home)?;
    if let Cmd::Logs { follow, lines } = cmd {
        return t.logs(follow, lines);
    }
    t.describe()?;
    match cmd {
        Cmd::Start => t.start(listen).await,
        Cmd::Stop => t.stop(),
        Cmd::Uninstall { purge } => t.uninstall(purge),
        Cmd::Doctor => {
            let termd = super::Paths::discover(Some(t.home.clone()))?.termd;
            println!(
                "looklook-termd: {}",
                termd
                    .as_ref()
                    .map_or_else(|| "缺失 / missing".into(), |p| p.display().to_string())
            );
            if t.managed {
                let status = t.systemctl(&["is-active"]).output()?;
                println!(
                    "systemd: {}",
                    String::from_utf8_lossy(&status.stdout).trim()
                );
            }
            t.ready(listen.unwrap_or(super::listen::DEFAULT))
                .await
                .context("检查服务 / Check: looklook logs · looklook start")?;
            ensure!(
                termd.is_some_and(
                    |p| p.is_file() && p.metadata().is_ok_and(|m| m.mode() & 0o111 != 0)
                ),
                "终端组件缺失，请重新安装 / Reinstall the complete package"
            );
            Ok(())
        }
        _ => unreachable!(),
    }
}
