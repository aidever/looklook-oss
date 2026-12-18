#![cfg(unix)]

use std::time::{Duration, Instant};

use anyhow::Result;
use term_proto::{
    CaptureMode, CellSpacer, ClientMsg, ClientScreen, ControlRequest, ControlResponse, CoreEvent,
    CreateSessionReq, FEATURE_TRZSZ, PROTOCOL_VERSION, ScreenSnapshot, ServerMsg, SessionEventMsg,
    StatusPill, StyleFlags, TermStreamDown, ViewState, ZstdStreamDecoder, encode_client_msg,
};
use termd::transport::{BoxedIo, connect, read_ipc_frame, write_ipc_frame};

async fn rpc(io: &mut BoxedIo, req: &ControlRequest) -> Result<ControlResponse> {
    let bytes = bincode::serialize(req)?;
    write_ipc_frame(io, &bytes).await?;
    let raw = read_ipc_frame(io)
        .await?
        .ok_or_else(|| anyhow::anyhow!("unexpected EOF from termd"))?;
    Ok(bincode::deserialize(&raw)?)
}

fn snap_plain_rows(snap: &ScreenSnapshot) -> Vec<String> {
    snap.lines
        .iter()
        .map(|row| {
            let mut s = String::new();
            for cell in &row.cells {
                if cell.spacer != CellSpacer::None {
                    continue;
                }
                s.push(cell.c);
                s.push_str(&cell.extra);
            }
            s.trim_end().to_owned()
        })
        .collect()
}

#[cfg(unix)]
async fn wait_for_text(endpoint: &str, id: &str, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(mut io) = connect(endpoint).await {
            if let Ok(ControlResponse::Text(Some(txt))) = rpc(
                &mut io,
                &ControlRequest::Capture {
                    id: id.into(),
                    mode: CaptureMode::PlainText {
                        include_scrollback: true,
                    },
                },
            )
            .await
            {
                if txt.contains(needle) {
                    return txt;
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for '{needle}' in session {id}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[cfg(unix)]
async fn wait_for_ping(endpoint: &str) -> ControlResponse {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(mut io) = connect(endpoint).await {
            if let Ok(resp @ ControlResponse::Pong { .. }) = rpc(&mut io, &ControlRequest::Ping).await
            {
                return resp;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for termd at {endpoint}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn daemon_session_queries_stream_pacing_resize_and_resume() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("termd.sock");
    let sock_str = sock.to_string_lossy().into_owned();

    let exe = env!("CARGO_BIN_EXE_looklook-termd");
    let mut daemon = std::process::Command::new(exe)
        .args(["--socket", &sock_str, "--no-idle-exit"])
        .spawn()
        .expect("spawn looklook-termd");

    let pong = wait_for_ping(&sock_str).await;
    match pong {
        ControlResponse::Pong {
            protocol_version,
            session_count,
            handover_supported,
            ..
        } => {
            assert_eq!(protocol_version, PROTOCOL_VERSION);
            assert_eq!(session_count, 0);
            assert!(handover_supported);
        }
        other => panic!("unexpected pong: {other:?}"),
    }

    let mut io = connect(&sock_str).await.unwrap();
    let created = rpc(
        &mut io,
        &ControlRequest::CreateSession(CreateSessionReq {
            id: "s1".into(),
            cmd: "/bin/sh".into(),
            args: Vec::new(),
            cwd: dir.path().to_string_lossy().into_owned(),
            env: Vec::new(),
            env_remove: Vec::new(),
            cols: 80,
            rows: 24,
        }),
    )
    .await
    .unwrap();
    assert!(matches!(created, ControlResponse::Session(_)));

    // Open a `looklook-term.v1` stream viewer, test Ack pacing + Delta reconstruction.
    let mut stream_io = connect(&sock_str).await.unwrap();
    let ready = rpc(
        &mut stream_io,
        &ControlRequest::OpenTermStream { id: "s1".into() },
    )
    .await
    .unwrap();
    assert!(matches!(ready, ControlResponse::StreamReady));

    let hello = encode_client_msg(&ClientMsg::Hello {
        protocol: PROTOCOL_VERSION.into(),
        cols: 80,
        rows: 24,
        client_id: Some("viewer-a".into()),
        last_frame: None,
        last_input_seq: 0,
    })
    .unwrap();
    write_ipc_frame(&mut stream_io, &hello).await.unwrap();

    let mut zdec = ZstdStreamDecoder::new().unwrap();
    let mut client_screen = ClientScreen::new();

    // Send input with seq=1 and duplicate seq=1 (must be ignored by dedup!).
    let cmd_in = encode_client_msg(&ClientMsg::Input {
        seq: 1,
        data: b"printf 'HEX=%s\\n' __STREAM_PROBE__\n".to_vec(),
    })
    .unwrap();
    write_ipc_frame(&mut stream_io, &cmd_in).await.unwrap();
    write_ipc_frame(&mut stream_io, &cmd_in).await.unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_welcome = false;
    let mut saw_probe = false;
    while Instant::now() < deadline {
        let pkt_raw = tokio::time::timeout(Duration::from_millis(500), read_ipc_frame(&mut stream_io))
            .await
            .ok()
            .and_then(|r| r.ok())
            .flatten();
        let Some(pkt_raw) = pkt_raw else {
            continue;
        };
        let TermStreamDown::ZstdChunk(chunk) = bincode::deserialize(&pkt_raw).unwrap() else {
            panic!("unexpected close");
        };
        for msg in zdec.feed(&chunk).unwrap() {
            match &msg {
                ServerMsg::Welcome { client_id, .. } => {
                    assert_eq!(client_id, "viewer-a");
                    saw_welcome = true;
                }
                ServerMsg::Snapshot { frame, .. } => {
                    client_screen.apply_server_msg(&msg).unwrap();
                    let ack = encode_client_msg(&ClientMsg::Ack { frame: *frame }).unwrap();
                    write_ipc_frame(&mut stream_io, &ack).await.unwrap();
                }
                ServerMsg::Delta(d) => {
                    client_screen.apply_server_msg(&msg).unwrap();
                    let ack = encode_client_msg(&ClientMsg::Ack { frame: d.frame }).unwrap();
                    write_ipc_frame(&mut stream_io, &ack).await.unwrap();
                }
                _ => {}
            }
        }
        if let Some(snap) = client_screen.snapshot() {
            let joined = snap_plain_rows(snap).join("\n");
            let count = joined.matches("HEX=__STREAM_PROBE__").count();
            if count == 1 {
                saw_probe = true;
                break;
            }
        }
    }
    assert!(saw_welcome);
    assert!(saw_probe, "viewer must reconstruct command output via Snapshot+Delta with input dedup");

    // Test disconnect & resume (Hello with last_frame & client_id).
    let resume_frame = client_screen.frame();
    drop(stream_io);
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Verify tmux-replacement RPC queries (§4.6).
    let _ = rpc(
        &mut io,
        &ControlRequest::SendLiteral {
            id: "s1".into(),
            data: "printf '\\033]2;custom_title\\007\\n'".into(),
        },
    )
    .await
    .unwrap();
    let _ = rpc(
        &mut io,
        &ControlRequest::SendKeys {
            id: "s1".into(),
            keys: vec!["Enter".into()],
        },
    )
    .await
    .unwrap();

    // Small resize below 20x5 must be ignored by resize policy.
    let mut resume_io = connect(&sock_str).await.unwrap();
    assert!(matches!(
        rpc(
            &mut resume_io,
            &ControlRequest::OpenTermStream { id: "s1".into() }
        )
        .await
        .unwrap(),
        ControlResponse::StreamReady
    ));
    let hello_resume = encode_client_msg(&ClientMsg::Hello {
        protocol: PROTOCOL_VERSION.into(),
        cols: 10,
        rows: 3,
        client_id: Some("viewer-a".into()),
        last_frame: Some(resume_frame),
        last_input_seq: 1,
    })
    .unwrap();
    write_ipc_frame(&mut resume_io, &hello_resume).await.unwrap();
    // Send valid View Hidden & Background toggle cleanly.
    write_ipc_frame(
        &mut resume_io,
        &encode_client_msg(&ClientMsg::View {
            state: ViewState::Background,
        })
        .unwrap(),
    )
    .await
    .unwrap();

    tokio::time::sleep(Duration::from_millis(200)).await;
    let pane = rpc(
        &mut io,
        &ControlRequest::GetPane { id: "s1".into() },
    )
    .await
    .unwrap();
    match pane {
        ControlResponse::Pane(Some(p)) => {
            assert!(p.alive);
            assert!(p.pid > 0);
            assert_eq!((p.cols, p.rows), (80, 24), "tiny 10x3 attach must not shrink PTY");
        }
        other => panic!("unexpected pane response: {other:?}"),
    }

    let pids = rpc(&mut io, &ControlRequest::PanePids { id: "s1".into() })
        .await
        .unwrap();
    assert!(matches!(pids, ControlResponse::Pids(ref v) if !v.is_empty()));

    let orphans = rpc(
        &mut io,
        &ControlRequest::ListOrphans {
            known_ids: vec!["other".into()],
        },
    )
    .await
    .unwrap();
    assert_eq!(orphans, ControlResponse::Ids(vec!["s1".into()]));

    let swept = rpc(
        &mut io,
        &ControlRequest::SweepOrphans {
            keep_ids: Vec::new(),
        },
    )
    .await
    .unwrap();
    assert_eq!(swept, ControlResponse::Ids(vec!["s1".into()]));

    drop(resume_io);
    let _ = daemon.kill();
    let _ = daemon.wait();
}

#[cfg(unix)]
#[tokio::test]
async fn unix_upgrade_handover_keeps_shell_and_state_alive() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("handover.sock");
    let sock_str = sock.to_string_lossy().into_owned();
    let exe = env!("CARGO_BIN_EXE_looklook-termd");

    let mut daemon_a = std::process::Command::new(exe)
        .args(["--socket", &sock_str, "--no-idle-exit"])
        .spawn()
        .expect("spawn old termd A");
    let pong_a = wait_for_ping(&sock_str).await;
    let pid_a = match pong_a {
        ControlResponse::Pong { pid, .. } => pid,
        other => panic!("unexpected pong A: {other:?}"),
    };

    let mut io = connect(&sock_str).await.unwrap();
    let created = rpc(
        &mut io,
        &ControlRequest::CreateSession(CreateSessionReq {
            id: "persist-1".into(),
            cmd: "/bin/sh".into(),
            args: Vec::new(),
            cwd: dir.path().to_string_lossy().into_owned(),
            env: Vec::new(),
            env_remove: Vec::new(),
            cols: 80,
            rows: 24,
        }),
    )
    .await
    .unwrap();
    assert!(matches!(created, ControlResponse::Session(_)));

    // Set an in-memory shell variable in daemon A that ONLY exists inside the live child shell.
    rpc(
        &mut io,
        &ControlRequest::SendLiteral {
            id: "persist-1".into(),
            data: "HANDOVER_TOKEN=alive_across_upgrade\n".into(),
        },
    )
    .await
    .unwrap();
    rpc(
        &mut io,
        &ControlRequest::SendLiteral {
            id: "persist-1".into(),
            data: "echo __READY_FOR_UPGRADE__\n".into(),
        },
    )
    .await
    .unwrap();
    wait_for_text(&sock_str, "persist-1", "__READY_FOR_UPGRADE__").await;
    drop(io);

    // Spawn new termd B with `--takeover` against A's socket.
    let mut daemon_b = std::process::Command::new(exe)
        .args(["--socket", &sock_str, "--takeover", "--no-idle-exit"])
        .spawn()
        .expect("spawn new termd B");

    // Wait for daemon A to exit cleanly after handing over FDs + serialized core state.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(Some(status)) = daemon_a.try_wait() {
            assert!(status.success(), "old termd A exited with {status}");
            break;
        }
        assert!(Instant::now() < deadline, "old termd A did not exit after handover");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // Verify socket now serves daemon B (`pid != pid_a`) with session `persist-1` intact!
    let pong_b = wait_for_ping(&sock_str).await;
    match pong_b {
        ControlResponse::Pong {
            pid, session_count, ..
        } => {
            assert_ne!(pid, pid_a);
            assert_eq!(session_count, 1);
        }
        other => panic!("unexpected pong B: {other:?}"),
    }

    // Old captured text survived core handover, AND writing a new command proves the shell
    // process kept running across the daemon replacement!
    let mut io_b = connect(&sock_str).await.unwrap();
    let before = rpc(
        &mut io_b,
        &ControlRequest::Capture {
            id: "persist-1".into(),
            mode: CaptureMode::PlainText {
                include_scrollback: true,
            },
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(before, ControlResponse::Text(Some(ref s)) if s.contains("__READY_FOR_UPGRADE__")),
        "previous screen text must survive handover"
    );

    rpc(
        &mut io_b,
        &ControlRequest::SendLiteral {
            id: "persist-1".into(),
            data: "echo TOKEN_NOW=$HANDOVER_TOKEN\n".into(),
        },
    )
    .await
    .unwrap();
    let after = wait_for_text(&sock_str, "persist-1", "TOKEN_NOW=alive_across_upgrade").await;
    assert!(after.contains("TOKEN_NOW=alive_across_upgrade"));

    let _ = rpc(
        &mut io_b,
        &ControlRequest::StopSession {
            id: "persist-1".into(),
        },
    )
    .await;
    let _ = daemon_b.kill();
    let _ = daemon_b.wait();
}

/// trzsz（设计稿 §5.8）：声明了 FEATURE_TRZSZ 的端收到握手起的原始字节（不进内核），done 之后回到正常模式；
/// 帧里的 acked_input_seq 在程序有输出之后才前进（本地预测回显 §5.7 靠它判断）。
#[cfg(unix)]
#[tokio::test]
async fn trzsz_raw_mode_and_echo_ack() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("termd.sock");
    let sock_str = sock.to_string_lossy().into_owned();
    let exe = env!("CARGO_BIN_EXE_looklook-termd");
    let mut daemon = std::process::Command::new(exe)
        .args(["--socket", &sock_str, "--no-idle-exit"])
        .spawn()
        .expect("spawn looklook-termd");
    wait_for_ping(&sock_str).await;

    let mut io = connect(&sock_str).await.unwrap();
    let created = rpc(
        &mut io,
        &ControlRequest::CreateSession(CreateSessionReq {
            id: "t1".into(),
            cmd: "/bin/sh".into(),
            args: Vec::new(),
            cwd: dir.path().to_string_lossy().into_owned(),
            env: Vec::new(),
            env_remove: Vec::new(),
            cols: 80,
            rows: 24,
        }),
    )
    .await
    .unwrap();
    assert!(matches!(created, ControlResponse::Session(_)));

    let mut s = connect(&sock_str).await.unwrap();
    let ready = rpc(&mut s, &ControlRequest::OpenTermStream { id: "t1".into() }).await.unwrap();
    assert!(matches!(ready, ControlResponse::StreamReady));
    let send = |msg: ClientMsg| encode_client_msg(&msg).unwrap();
    write_ipc_frame(
        &mut s,
        &send(ClientMsg::Hello {
            protocol: PROTOCOL_VERSION.into(),
            cols: 80,
            rows: 24,
            client_id: Some("trz".into()),
            last_frame: None,
            last_input_seq: 0,
        }),
    )
    .await
    .unwrap();
    write_ipc_frame(&mut s, &send(ClientMsg::Features { flags: FEATURE_TRZSZ })).await.unwrap();
    // 命令行本身的回显里魔术串被拆开了，只有 printf 的输出是完整的
    write_ipc_frame(
        &mut s,
        &send(ClientMsg::Input {
            seq: 1,
            data: b"printf 'BEFORE\\n::TR''ZSZ:TRANSFER:R:1.1.5:0000000000000\\nSECRET\\n'\n".to_vec(),
        }),
    )
    .await
    .unwrap();

    let mut zdec = ZstdStreamDecoder::new().unwrap();
    let mut screen = ClientScreen::new();
    let mut caps = String::new();
    let mut raw_id = None;
    let mut raw = Vec::new();
    let mut phase = 0;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        assert!(Instant::now() < deadline, "phase {phase} timed out; raw={:?}", String::from_utf8_lossy(&raw));
        let pkt = tokio::time::timeout(Duration::from_millis(300), read_ipc_frame(&mut s))
            .await
            .ok()
            .and_then(|r| r.ok())
            .flatten();
        if let Some(pkt) = pkt {
            let TermStreamDown::ZstdChunk(chunk) = bincode::deserialize(&pkt).unwrap() else {
                panic!("closed");
            };
            for msg in zdec.feed(&chunk).unwrap() {
                match &msg {
                    ServerMsg::Welcome { protocol, .. } => caps = protocol.clone(),
                    ServerMsg::Snapshot { frame, .. } | ServerMsg::Delta(term_proto::ScreenDelta { frame, .. }) => {
                        let frame = *frame;
                        screen.apply_server_msg(&msg).unwrap();
                        write_ipc_frame(&mut s, &send(ClientMsg::Ack { frame })).await.unwrap();
                    }
                    ServerMsg::Raw { id, data } => {
                        raw_id = Some(*id);
                        raw.extend_from_slice(data);
                    }
                    _ => {}
                }
            }
        }
        let text = screen.snapshot().map(|s| snap_plain_rows(s).join("\n")).unwrap_or_default();
        match phase {
            // 原始字节不受发帧节奏限制，可能比画出 BEFORE 的那一帧先到
            0 if String::from_utf8_lossy(&raw).contains("SECRET") && text.contains("\nBEFORE") => {
                assert!(
                    !text.lines().any(|l| l.starts_with("::TRZSZ") || l == "SECRET"),
                    "raw bytes must not reach the kernel: {text}"
                );
                assert!(raw.starts_with(b"::TRZSZ:TRANSFER:R:"), "{:?}", String::from_utf8_lossy(&raw));
                assert!(screen.acked_input_seq() >= 1);
                // 端说：这一段处理完了，顺带写一行到屏幕上
                write_ipc_frame(
                    &mut s,
                    &send(ClientMsg::Raw {
                        id: raw_id.unwrap(),
                        consumed: raw.len() as u64,
                        write: b"WRITTEN-BY-CLIENT\r\n".to_vec(),
                        done: true,
                    }),
                )
                .await
                .unwrap();
                write_ipc_frame(&mut s, &send(ClientMsg::Input { seq: 2, data: b"echo BACK''TO''NORMAL\n".to_vec() }))
                    .await
                    .unwrap();
                phase = 1;
            }
            1 if text.contains("BACKTONORMAL") => {
                assert!(text.contains("WRITTEN-BY-CLIENT"), "{text}");
                assert!(!text.lines().any(|l| l == "SECRET"), "{text}");
                break;
            }
            _ => {}
        }
    }
    assert_eq!(caps, format!("{PROTOCOL_VERSION} trzsz"));
    // 没有输出的输入：过了宽限期也会确认（端上靠这一帧撤掉没回显的预测）
    write_ipc_frame(&mut s, &send(ClientMsg::Input { seq: 3, data: b"\x1b".to_vec() })).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while screen.acked_input_seq() < 3 {
        assert!(Instant::now() < deadline, "echo ack for silent input");
        let Ok(Ok(Some(pkt))) = tokio::time::timeout(Duration::from_millis(300), read_ipc_frame(&mut s)).await else {
            continue;
        };
        let TermStreamDown::ZstdChunk(chunk) = bincode::deserialize(&pkt).unwrap() else { panic!("closed") };
        for msg in zdec.feed(&chunk).unwrap() {
            if let ServerMsg::Snapshot { frame, .. } | ServerMsg::Delta(term_proto::ScreenDelta { frame, .. }) = &msg {
                let frame = *frame;
                screen.apply_server_msg(&msg).unwrap();
                write_ipc_frame(&mut s, &send(ClientMsg::Ack { frame })).await.unwrap();
            }
        }
    }
    let _ = daemon.kill();
    let _ = daemon.wait();
}

#[cfg(target_os = "linux")]
fn count_ptmx_fds(pid: u32) -> usize {
    let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            std::fs::read_link(e.path())
                .ok()
                .and_then(|p| p.to_str().map(|s| s.ends_with("/ptmx")))
                .unwrap_or(false)
        })
        .count()
}

/// 回归测试：
/// 1. `StopSession` 后 `Arc<Session>` 必须真正 Drop，不能因 resize 任务强引用自锁而残留单个 `/dev/pts/ptmx` FD；
/// 2. 子进程自然退出后即使尚未 `StopSession`，也应立即释放 `master` PTY FD，同时保留屏幕快照可供 `Capture`。
#[cfg(target_os = "linux")]
#[tokio::test]
async fn stop_and_exited_sessions_release_ptmx_fds() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("termd.sock");
    let sock_str = sock.to_string_lossy().into_owned();
    let exe = env!("CARGO_BIN_EXE_looklook-termd");
    let mut daemon = std::process::Command::new(exe)
        .args(["--socket", &sock_str, "--no-idle-exit"])
        .spawn()
        .expect("spawn looklook-termd");
    let pid = daemon.id();
    wait_for_ping(&sock_str).await;
    assert_eq!(count_ptmx_fds(pid), 0);

    let mut io = connect(&sock_str).await.unwrap();
    for i in 0..5 {
        let resp = rpc(
            &mut io,
            &ControlRequest::CreateSession(CreateSessionReq {
                id: format!("live-{i}"),
                cmd: "/bin/sh".into(),
                args: Vec::new(),
                cwd: dir.path().to_string_lossy().into_owned(),
                env: Vec::new(),
                env_remove: Vec::new(),
                cols: 80,
                rows: 24,
            }),
        )
        .await
        .unwrap();
        assert!(matches!(resp, ControlResponse::Session(_)));
    }
    // 每个活跃会话持有 master + reader dup 两个 ptmx FD
    assert_eq!(count_ptmx_fds(pid), 10);

    for i in 0..5 {
        let resp = rpc(&mut io, &ControlRequest::StopSession { id: format!("live-{i}") })
            .await
            .unwrap();
        assert!(matches!(resp, ControlResponse::Ok { changed: true }));
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    while count_ptmx_fds(pid) != 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(count_ptmx_fds(pid), 0, "stopped sessions leaked ptmx FDs");

    // 子进程自然退出：不调用 StopSession 时也应回收 ptmx，且仍可 Capture 退出前输出
    for i in 0..3 {
        let resp = rpc(
            &mut io,
            &ControlRequest::CreateSession(CreateSessionReq {
                id: format!("short-{i}"),
                cmd: "/bin/sh".into(),
                args: vec!["-c".into(), format!("echo EXITED-{i}; exit 0")],
                cwd: dir.path().to_string_lossy().into_owned(),
                env: Vec::new(),
                env_remove: Vec::new(),
                cols: 80,
                rows: 24,
            }),
        )
        .await
        .unwrap();
        assert!(matches!(resp, ControlResponse::Session(_)));
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let mut all_exited = true;
        for i in 0..3 {
            let resp = rpc(&mut io, &ControlRequest::GetPane { id: format!("short-{i}") })
                .await
                .unwrap();
            if let ControlResponse::Pane(Some(p)) = resp {
                if p.alive {
                    all_exited = false;
                }
            }
        }
        if all_exited && count_ptmx_fds(pid) == 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "exited sessions still holding {} ptmx FDs",
            count_ptmx_fds(pid)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    for i in 0..3 {
        let cap = rpc(
            &mut io,
            &ControlRequest::Capture {
                id: format!("short-{i}"),
                mode: term_proto::CaptureMode::PlainText { include_scrollback: true },
            },
        )
        .await
        .unwrap();
        let ControlResponse::Text(Some(txt)) = cap else {
            panic!("expected capture text for short-{i}");
        };
        assert!(txt.contains(&format!("EXITED-{i}")), "got: {txt}");
        let _ = rpc(&mut io, &ControlRequest::StopSession { id: format!("short-{i}") }).await;
    }
    assert_eq!(count_ptmx_fds(pid), 0);

    let _ = daemon.kill();
    let _ = daemon.wait();
}

/// 回归测试：`looklook-termd` 启动入口会主动抬升 `RLIMIT_NOFILE` 软上限（即使父进程传入很低的软上限）。
#[cfg(target_os = "linux")]
#[tokio::test]
async fn daemon_raises_soft_fd_limit() {
    use std::os::unix::process::CommandExt;

    let mut cur = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut cur) }, 0);
    if cur.rlim_max <= 256 {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("termd-rlimit.sock");
    let sock_str = sock.to_string_lossy().into_owned();
    let exe = env!("CARGO_BIN_EXE_looklook-termd");
    let rlim_max = cur.rlim_max;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["--socket", &sock_str, "--no-idle-exit"]);
    unsafe {
        cmd.pre_exec(move || {
            let low = libc::rlimit { rlim_cur: 256, rlim_max };
            if libc::setrlimit(libc::RLIMIT_NOFILE, &low) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut daemon = cmd.spawn().expect("spawn looklook-termd");
    let pid = daemon.id();
    wait_for_ping(&sock_str).await;

    let limits = std::fs::read_to_string(format!("/proc/{pid}/limits")).unwrap();
    let soft: u64 = limits
        .lines()
        .find(|l| l.starts_with("Max open files"))
        .and_then(|l| l.split_whitespace().nth(3))
        .and_then(|s| s.parse().ok())
        .expect("parse Max open files soft limit");
    let expected = (rlim_max as u64).min(65_536);
    assert!(
        soft >= expected,
        "expected daemon soft RLIMIT_NOFILE >= {expected}, got {soft}"
    );

    let _ = daemon.kill();
    let _ = daemon.wait();
}

#[cfg(unix)]
#[tokio::test]
async fn daemon_snapshot_and_subscribe_events_osc_notify() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("termd-events.sock");
    let sock_str = sock.to_string_lossy().into_owned();
    let exe = env!("CARGO_BIN_EXE_looklook-termd");

    let child = std::process::Command::new(exe)
        .args(["--socket", &sock_str, "--no-idle-exit"])
        .spawn()
        .expect("spawn looklook-termd");
    struct DaemonGuard(std::process::Child);
    impl Drop for DaemonGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let _guard = DaemonGuard(child);
    wait_for_ping(&sock_str).await;

    let mut ctrl = connect(&sock_str).await.unwrap();
    let created = rpc(
        &mut ctrl,
        &ControlRequest::CreateSession(CreateSessionReq {
            id: "ev1".into(),
            cmd: "/bin/sh".into(),
            args: vec![],
            cwd: dir.path().to_string_lossy().into_owned(),
            env: vec![("TERM".into(), "xterm-256color".into())],
            env_remove: vec![],
            cols: 80,
            rows: 24,
        }),
    )
    .await
    .unwrap();
    assert!(matches!(created, ControlResponse::Session(_)));

    // Open SubscribeEvents stream filtered to "ev1".
    let mut sub_io = connect(&sock_str).await.unwrap();
    let sub_resp = rpc(
        &mut sub_io,
        &ControlRequest::SubscribeEvents {
            id: Some("ev1".into()),
        },
    )
    .await
    .unwrap();
    assert!(matches!(sub_resp, ControlResponse::StreamReady));

    // Emit styled text (DIM + INVERSE) and OSC 9 / 99 / 777 notifications inside the PTY.
    let script = concat!(
        r#"printf '\033[2mDIMTXT\033[0m \033[7mINVTXT\033[0m\r\n'"#,
        r#" && printf '\033]9;Approval needed\007'"#,
        r#" && printf '\033]99;i=1:p=body;Task done\033\\'"#,
        r#" && printf '\033]777;notify;Codex;Waiting\007'"#,
        r#" && echo SNAP_READY"#,
        "\r"
    );
    let sent = rpc(
        &mut ctrl,
        &ControlRequest::SendLiteral {
            id: "ev1".into(),
            data: script.into(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(sent, ControlResponse::Ok { changed: true }));

    // Collect pushed events until all three OSC notifications + ScreenDirty arrive.
    let mut saw_dirty = false;
    let mut saw_osc9 = false;
    let mut saw_osc99 = false;
    let mut saw_osc777 = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !(saw_dirty && saw_osc9 && saw_osc99 && saw_osc777) {
        let remain = deadline.saturating_duration_since(Instant::now());
        let frame = tokio::time::timeout(remain, read_ipc_frame(&mut sub_io))
            .await
            .expect("timeout waiting for SessionEventMsg")
            .unwrap()
            .expect("unexpected EOF on event stream");
        let msg: SessionEventMsg = bincode::deserialize(&frame).unwrap();
        assert_eq!(msg.session_id(), "ev1");
        match msg {
            SessionEventMsg::ScreenDirty { generation, .. } if generation > 0 => {
                saw_dirty = true;
            }
            SessionEventMsg::Core {
                event:
                    CoreEvent::Notify {
                        source,
                        title,
                        body,
                    },
                ..
            } => {
                if source == "osc9" && title.is_none() && body == "Approval needed" {
                    saw_osc9 = true;
                } else if source == "osc99" && title.is_none() && body == "Task done" {
                    saw_osc99 = true;
                } else if source == "osc777"
                    && title.as_deref() == Some("Codex")
                    && body == "Waiting"
                {
                    saw_osc777 = true;
                }
            }
            _ => {}
        }
    }
    assert!(saw_dirty, "expected ScreenDirty event");
    assert!(saw_osc9, "expected OSC 9 Notify event");
    assert!(saw_osc99, "expected OSC 99 Notify event");
    assert!(saw_osc777, "expected OSC 777 Notify event");

    // Verify structured Snapshot preserves both text and cell StyleFlags (DIM / INVERSE).
    wait_for_text(&sock_str, "ev1", "SNAP_READY").await;
    let snap_resp = rpc(
        &mut ctrl,
        &ControlRequest::Snapshot { id: "ev1".into() },
    )
    .await
    .unwrap();
    let ControlResponse::Snapshot(Some(snap)) = snap_resp else {
        panic!("expected ControlResponse::Snapshot(Some(_)), got {snap_resp:?}");
    };
    let rows = snap_plain_rows(&snap);
    let styled_row_idx = rows
        .iter()
        .rposition(|r| r.contains("DIMTXT") && r.contains("INVTXT") && !r.contains("printf"))
        .unwrap_or_else(|| panic!("expected styled row in snapshot, got: {rows:?}"));
    let dim_col = rows[styled_row_idx].find("DIMTXT").unwrap();
    let inv_col = rows[styled_row_idx].find("INVTXT").unwrap();
    let dim_cell = snap.resolve_cell(styled_row_idx, dim_col).unwrap();
    let inv_cell = snap.resolve_cell(styled_row_idx, inv_col).unwrap();
    assert!(
        dim_cell.flags.contains(StyleFlags::DIM),
        "expected DIM flag on DIMTXT cell, got {:?}",
        dim_cell.flags
    );
    assert!(
        inv_cell.flags.contains(StyleFlags::INVERSE),
        "expected INVERSE flag on INVTXT cell, got {:?}",
        inv_cell.flags
    );

    // Stopping the session should push SessionEventMsg::Closed to the subscriber.
    let stopped = rpc(
        &mut ctrl,
        &ControlRequest::StopSession { id: "ev1".into() },
    )
    .await
    .unwrap();
    assert!(matches!(stopped, ControlResponse::Ok { changed: true }));

    let mut saw_closed = false;
    let close_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < close_deadline {
        let remain = close_deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(remain, read_ipc_frame(&mut sub_io)).await {
            Ok(Ok(Some(frame))) => {
                let msg: SessionEventMsg = bincode::deserialize(&frame).unwrap();
                if matches!(msg, SessionEventMsg::Closed { ref session_id, .. } if session_id == "ev1")
                {
                    saw_closed = true;
                    break;
                }
            }
            _ => break,
        }
    }
    assert!(saw_closed, "expected Closed event after StopSession");
}

#[cfg(unix)]
#[tokio::test]
async fn daemon_status_pills_and_unread_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("termd-meta.sock");
    let sock_str = sock.to_string_lossy().into_owned();
    let exe = env!("CARGO_BIN_EXE_looklook-termd");

    let child = std::process::Command::new(exe)
        .args(["--socket", &sock_str, "--no-idle-exit"])
        .spawn()
        .expect("spawn looklook-termd");
    struct DaemonGuard(std::process::Child);
    impl Drop for DaemonGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let _guard = DaemonGuard(child);
    wait_for_ping(&sock_str).await;

    let mut ctrl = connect(&sock_str).await.unwrap();
    let created = rpc(
        &mut ctrl,
        &ControlRequest::CreateSession(CreateSessionReq {
            id: "m1".into(),
            cmd: "/bin/sh".into(),
            args: vec![],
            cwd: dir.path().to_string_lossy().into_owned(),
            env: vec![],
            env_remove: vec![],
            cols: 80,
            rows: 24,
        }),
    )
    .await
    .unwrap();
    assert!(matches!(created, ControlResponse::Session(_)));

    // Set two keyed status pills with different priorities and verify ordering.
    let s1 = rpc(
        &mut ctrl,
        &ControlRequest::SetStatus {
            id: "m1".into(),
            key: "build".into(),
            label: "Building".into(),
            tone: Some("info".into()),
            icon: None,
            priority: 10,
        },
    )
    .await
    .unwrap();
    assert!(matches!(s1, ControlResponse::Ok { changed: true }));

    let s2 = rpc(
        &mut ctrl,
        &ControlRequest::SetStatus {
            id: "m1".into(),
            key: "agent".into(),
            label: "Waiting Approval".into(),
            tone: Some("warn".into()),
            icon: Some("shield".into()),
            priority: 50,
        },
    )
    .await
    .unwrap();
    assert!(matches!(s2, ControlResponse::Ok { changed: true }));

    let meta_resp = rpc(
        &mut ctrl,
        &ControlRequest::GetAgentMeta {
            id: Some("m1".into()),
        },
    )
    .await
    .unwrap();
    let ControlResponse::AgentMeta(mut metas) = meta_resp else {
        panic!("expected AgentMeta, got {meta_resp:?}");
    };
    assert_eq!(metas.len(), 1);
    let m = metas.remove(0);
    assert_eq!(
        m.statuses
            .iter()
            .map(|p: &StatusPill| p.key.as_str())
            .collect::<Vec<_>>(),
        vec!["agent", "build"]
    );

    // PushNotify increments unread_count; user input clears it automatically.
    let pn = rpc(
        &mut ctrl,
        &ControlRequest::PushNotify {
            id: "m1".into(),
            source: "hook".into(),
            title: Some("Claude".into()),
            body: "Needs approval".into(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(pn, ControlResponse::Ok { changed: true }));

    let ControlResponse::AgentMeta(metas_after_notify) = rpc(
        &mut ctrl,
        &ControlRequest::GetAgentMeta {
            id: Some("m1".into()),
        },
    )
    .await
    .unwrap() else {
        panic!("expected AgentMeta");
    };
    assert_eq!(metas_after_notify[0].unread_count, 1);

    let _ = rpc(
        &mut ctrl,
        &ControlRequest::SendLiteral {
            id: "m1".into(),
            data: "echo ok\r".into(),
        },
    )
    .await
    .unwrap();

    let ControlResponse::AgentMeta(metas_after_input) = rpc(
        &mut ctrl,
        &ControlRequest::GetAgentMeta {
            id: Some("m1".into()),
        },
    )
    .await
    .unwrap() else {
        panic!("expected AgentMeta");
    };
    assert_eq!(metas_after_input[0].unread_count, 0);

    // ClearStatus removes a single pill and leaves the other.
    let clr = rpc(
        &mut ctrl,
        &ControlRequest::ClearStatus {
            id: "m1".into(),
            key: Some("build".into()),
        },
    )
    .await
    .unwrap();
    assert!(matches!(clr, ControlResponse::Ok { changed: true }));

    let ControlResponse::AgentMeta(metas_after_clear) = rpc(
        &mut ctrl,
        &ControlRequest::GetAgentMeta {
            id: Some("m1".into()),
        },
    )
    .await
    .unwrap() else {
        panic!("expected AgentMeta");
    };
    assert_eq!(metas_after_clear[0].statuses.len(), 1);
    assert_eq!(metas_after_clear[0].statuses[0].key, "agent");

    // Explicit MarkRead is idempotent when unread_count is already 0.
    let mr = rpc(&mut ctrl, &ControlRequest::MarkRead { id: "m1".into() })
        .await
        .unwrap();
    assert!(matches!(mr, ControlResponse::Ok { changed: false }));
}
