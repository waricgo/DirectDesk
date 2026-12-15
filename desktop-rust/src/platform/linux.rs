#![cfg(target_os = "linux")]

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::os::fd::IntoRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use ashpd::desktop::remote_desktop::{Axis, DeviceType, KeyState, RemoteDesktop};
use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
use ashpd::desktop::PersistMode;
use tokio::sync::mpsc;
use x11rb::connection::Connection;
use x11rb::protocol::randr;
use x11rb::protocol::xproto::{self, ConnectionExt as XProtoExt, ImageFormat};
use x11rb::protocol::xtest::ConnectionExt as XTestExt;
use x11rb::rust_connection::RustConnection;

pub use crate::audio_cpal::{run_host_audio_loop, spawn_client_audio_player};
pub use crate::codec_openh264::{H264Decoder, H264Encoder};
use crate::config::{load_or_init_config, update_wayland_restore_token};
use crate::media_types::{
    build_x11_keysym_table, clamp_pointer_to_bounds, clamp_x11_capture_rect,
    lookup_x11_keysym_for_group, validate_x11_bgra_reply, CapturedBgra, HostMouseArbitrator,
    MonitorDescriptor, MouseArbitration, X11KeysymMatch,
};
use crate::protocol::PlatformKind;

const X11_SHIFT_LEFT_KC: u8 = 50;

static CONTROL_AUTHORIZED: AtomicBool = AtomicBool::new(false);
static SELECTED_DISPLAY_ID: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static CLIPBOARD_HOLDER: OnceLock<Mutex<Option<arboard::Clipboard>>> = OnceLock::new();
static WAYLAND_STATE: OnceLock<Mutex<Option<WaylandHandle>>> = OnceLock::new();
static LAST_CAPTURE_ERROR: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static MOUSE_ARBITRATOR: OnceLock<Mutex<HostMouseArbitrator>> = OnceLock::new();
static ACTIVE_SHORTCUT_MODS: OnceLock<Mutex<HashMap<String, (bool, bool, bool, bool)>>> =
    OnceLock::new();
static HELD_MOD_EVDEV: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();

fn active_shortcut_mods() -> &'static Mutex<HashMap<String, (bool, bool, bool, bool)>> {
    ACTIVE_SHORTCUT_MODS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn held_mod_evdev() -> &'static Mutex<HashSet<i32>> {
    HELD_MOD_EVDEV.get_or_init(|| Mutex::new(HashSet::new()))
}

fn mouse_arbitrator() -> &'static Mutex<HostMouseArbitrator> {
    MOUSE_ARBITRATOR.get_or_init(|| Mutex::new(HostMouseArbitrator::new()))
}

#[derive(Clone)]
struct WaylandHandle {
    latest_frame: Arc<Mutex<Option<CapturedBgra>>>,
    frame_seq: Arc<AtomicU64>,
    dimensions: Arc<Mutex<(u32, u32)>>,
    input_tx: mpsc::UnboundedSender<WaylandCmd>,
    shutdown: Arc<AtomicBool>,
}

fn set_last_capture_error(err: Option<String>) {
    let lock = LAST_CAPTURE_ERROR.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = lock.lock() {
        *g = err;
    }
}

pub fn take_last_capture_error() -> Option<String> {
    let lock = LAST_CAPTURE_ERROR.get_or_init(|| Mutex::new(None));
    lock.lock().ok().and_then(|mut g| g.take())
}

enum WaylandCmd {
    MouseMove { x_norm: f64, y_norm: f64 },
    MouseButton { evdev_btn: i32, down: bool },
    Wheel { axis: Axis, steps: i32 },
    KeyCode { evdev_code: i32, down: bool },
    KeySym { keysym: i32, down: bool },
}

pub fn current_platform() -> PlatformKind {
    PlatformKind::Linux
}

pub fn default_device_name() -> String {
    if let Ok(h) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = h.trim().to_string();
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("USER").map(|u| format!("{u}-Linux")))
        .unwrap_or_else(|_| "Linux-PC".to_string())
}

pub fn init_platform() {}

pub fn is_wayland_session() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_SESSION_TYPE")
            .map(|v| v.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false)
}

pub fn set_control_authorized(authorized: bool) {
    CONTROL_AUTHORIZED.store(authorized, Ordering::SeqCst);
    if !authorized {
        if let Ok(mut arb) = mouse_arbitrator().lock() {
            arb.reset();
        }
        if let Ok(mut map) = active_shortcut_mods().lock() {
            map.clear();
        }
        let dangling: Vec<i32> = held_mod_evdev()
            .lock()
            .map(|mut s| s.drain().collect())
            .unwrap_or_default();
        if !dangling.is_empty() {
            if let Some(wh) = active_wayland_handle() {
                for kc in dangling {
                    let _ = wh.input_tx.send(WaylandCmd::KeyCode {
                        evdev_code: kc,
                        down: false,
                    });
                }
            } else if let Ok(guard) = x11_conn().lock() {
                if let Some((conn, root, _, _)) = guard.as_ref() {
                    for kc in dangling {
                        let x11_kc = (kc + 8) as u8;
                        let _ = conn.xtest_fake_input(3, x11_kc, x11rb::CURRENT_TIME, *root, 0, 0, 0);
                    }
                    let _ = conn.flush();
                }
            }
        }
    }
}

pub fn is_control_authorized() -> bool {
    CONTROL_AUTHORIZED.load(Ordering::SeqCst)
}

pub fn set_selected_display_id(id: Option<String>) {
    let lock = SELECTED_DISPLAY_ID.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = lock.lock() {
        *g = id;
    }
}

pub fn get_selected_display_id() -> Option<String> {
    let lock = SELECTED_DISPLAY_ID.get_or_init(|| Mutex::new(None));
    lock.lock().ok().and_then(|g| g.clone())
}

pub fn check_permissions() -> (bool, bool) {
    (true, true)
}

pub fn request_screen_permission() {}

pub fn request_input_permission() {}

pub fn on_host_session_ended() {
    set_selected_display_id(None);
    set_last_capture_error(None);
    if let Some(lock) = WAYLAND_STATE.get() {
        if let Ok(mut guard) = lock.lock() {
            if let Some(wh) = guard.take() {
                wh.shutdown.store(true, Ordering::SeqCst);
            }
        }
    }
}

fn x11_enumerate_monitors() -> Vec<MonitorDescriptor> {
    let mut list = Vec::new();
    if let Ok((conn, screen_num)) = x11rb::connect(None) {
        let screen = &conn.setup().roots[screen_num];
        let root = screen.root;
        if let Ok(cookie) = randr::get_monitors(&conn, root, true) {
            if let Ok(reply) = cookie.reply() {
                for (idx, m) in reply.monitors.iter().enumerate() {
                    let w = m.width.max(1) as i32;
                    let h = m.height.max(1) as i32;
                    let id = conn
                        .get_atom_name(m.name)
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .map(|r| String::from_utf8_lossy(&r.name).into_owned())
                        .unwrap_or_else(|| format!("x11-{}", idx + 1));
                    list.push(MonitorDescriptor {
                        id,
                        name: format!("Monitor {} ({w}x{h})", idx + 1),
                        x: m.x as i32,
                        y: m.y as i32,
                        width: w,
                        height: h,
                        work_x: m.x as i32,
                        work_y: m.y as i32,
                        work_w: w,
                        work_h: h,
                        is_primary: m.primary,
                    });
                }
            }
        }
        if list.is_empty() {
            let w = screen.width_in_pixels.max(1) as i32;
            let h = screen.height_in_pixels.max(1) as i32;
            list.push(MonitorDescriptor {
                id: "x11-primary".to_string(),
                name: format!("Display 1 ({w}x{h})"),
                x: 0,
                y: 0,
                width: w,
                height: h,
                work_x: 0,
                work_y: 0,
                work_w: w,
                work_h: h,
                is_primary: true,
            });
        }
    }
    list
}

pub fn enumerate_monitors() -> Vec<MonitorDescriptor> {
    if is_wayland_session() {
        if let Some(lock) = WAYLAND_STATE.get() {
            if let Ok(guard) = lock.lock() {
                if let Some(wh) = guard.as_ref() {
                    if let Ok((w, h)) = wh.dimensions.lock().map(|d| *d) {
                        if w > 0 && h > 0 {
                            return vec![MonitorDescriptor {
                                id: "wayland-portal".to_string(),
                                name: format!("Wayland Screen ({w}x{h})"),
                                x: 0,
                                y: 0,
                                width: w as i32,
                                height: h as i32,
                                work_x: 0,
                                work_y: 0,
                                work_w: w as i32,
                                work_h: h as i32,
                                is_primary: true,
                            }];
                        }
                    }
                }
            }
        }
    }
    let mut list = x11_enumerate_monitors();
    if list.is_empty() {
        list.push(MonitorDescriptor {
            id: "default".to_string(),
            name: "Screen (1920x1080)".to_string(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            work_x: 0,
            work_y: 0,
            work_w: 1920,
            work_h: 1080,
            is_primary: true,
        });
    }
    list
}

pub fn get_selected_monitor() -> MonitorDescriptor {
    let monitors = enumerate_monitors();
    if let Some(sel) = get_selected_display_id() {
        if let Some(m) = monitors.iter().find(|m| m.id == sel) {
            return m.clone();
        }
    }
    monitors
        .iter()
        .find(|m| m.is_primary)
        .cloned()
        .unwrap_or_else(|| monitors[0].clone())
}

pub fn compute_span_bounds() -> Option<(i32, i32, i32, i32)> {
    let displays = enumerate_monitors();
    if displays.len() < 2 {
        return None;
    }
    let min_x = displays.iter().map(|d| d.work_x).min()?;
    let max_x = displays.iter().map(|d| d.work_x + d.work_w).max()?;
    let overlap_top = displays.iter().map(|d| d.work_y).max()?;
    let overlap_bottom = displays.iter().map(|d| d.work_y + d.work_h).min()?;

    if overlap_bottom - overlap_top >= 480 {
        Some((min_x, overlap_top, max_x - min_x, overlap_bottom - overlap_top))
    } else {
        let min_y = displays.iter().map(|d| d.work_y).min()?;
        let max_y = displays.iter().map(|d| d.work_y + d.work_h).max()?;
        Some((min_x, min_y, max_x - min_x, max_y - min_y))
    }
}

fn spawn_gst_process(
    raw_fd: i32,
    node_id: u32,
    sw: u32,
    sh: u32,
    always_copy: bool,
) -> Result<Child, String> {
    let fd_arg = format!("fd={raw_fd}");
    let path_arg = format!("path={node_id}");
    let caps_arg = format!("video/x-raw,format=BGRA,width={sw},height={sh}");
    let mut args = vec![
        "-q".to_string(),
        "pipewiresrc".to_string(),
        fd_arg,
        path_arg,
        "do-timestamp=true".to_string(),
    ];
    if always_copy {
        args.push("always-copy=true".to_string());
    }
    args.extend([
        "!".to_string(),
        "videoconvert".to_string(),
        "!".to_string(),
        "videoscale".to_string(),
        "!".to_string(),
        caps_arg,
        "!".to_string(),
        "fdsink".to_string(),
        "fd=1".to_string(),
    ]);

    let mut gst_cmd = Command::new("gst-launch-1.0");
    gst_cmd
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    unsafe {
        gst_cmd.pre_exec(move || {
            let flags = libc::fcntl(raw_fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(raw_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
            }
            Ok(())
        });
    }

    let spawn_res = gst_cmd.spawn();
    unsafe { libc::close(raw_fd) };
    spawn_res.map_err(|e| format!("spawn gst-launch-1.0 failed: {e}"))
}

fn spawn_gst_stderr_tail_reader(
    stderr_opt: Option<std::process::ChildStderr>,
) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let Some(mut stderr) = stderr_opt else {
            return String::new();
        };
        let mut collected: Vec<u8> = Vec::new();
        let mut buf = [0u8; 512];
        while let Ok(n) = stderr.read(&mut buf) {
            if n == 0 {
                break;
            }
            collected.extend_from_slice(&buf[..n]);
            if collected.len() > 2048 {
                let drop_n = collected.len() - 1024;
                collected.drain(..drop_n);
            }
        }
        let tail_start = collected.len().saturating_sub(512);
        let s = String::from_utf8_lossy(&collected[tail_start..]);
        s.replace(['\r', '\n'], " ").trim().to_string()
    })
}

fn spawn_gst_pipewire_reader(
    raw_fd: i32,
    node_id: u32,
    sw: u32,
    sh: u32,
    latest_frame: Arc<Mutex<Option<CapturedBgra>>>,
    frame_seq: Arc<AtomicU64>,
    shutdown: Arc<AtomicBool>,
) -> Result<(), String> {
    let mut backup_fd = unsafe { libc::fcntl(raw_fd, libc::F_DUPFD_CLOEXEC, 0) };
    let mut child = match spawn_gst_process(raw_fd, node_id, sw, sh, false) {
        Ok(c) => c,
        Err(e) => {
            if backup_fd >= 0 {
                unsafe { libc::close(backup_fd) };
            }
            return Err(e);
        }
    };

    let mut stdout = match child.stdout.take() {
        Some(s) => s,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            if backup_fd >= 0 {
                unsafe { libc::close(backup_fd) };
            }
            return Err("gst-launch stdout missing".to_string());
        }
    };
    let mut stderr_handle = spawn_gst_stderr_tail_reader(child.stderr.take());

    std::thread::spawn(move || {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let frame_bytes = (sw as usize) * (sh as usize) * 4;
            let mut frame_buf = vec![0u8; frame_bytes];
            let mut always_copy = false;
            let mut emitted_frames = 0u64;

            loop {
                while !shutdown.load(Ordering::SeqCst) {
                    if stdout.read_exact(&mut frame_buf).is_err() {
                        break;
                    }
                    emitted_frames += 1;
                    if emitted_frames == 1 && backup_fd >= 0 {
                        unsafe { libc::close(backup_fd) };
                        backup_fd = -1;
                    }
                    if let Ok(mut g) = latest_frame.lock() {
                        *g = Some(CapturedBgra {
                            width: sw,
                            height: sh,
                            stride: (sw as usize) * 4,
                            data: frame_buf.clone(),
                            is_duplicate: false,
                        });
                        frame_seq.fetch_add(1, Ordering::Release);
                    }
                }

                let _ = child.kill();
                let status = child.wait().ok();
                let stderr_tail = stderr_handle.join().unwrap_or_default();

                if shutdown.load(Ordering::SeqCst) {
                    break;
                }

                crate::diag_log::log_line(
                    "HOST",
                    &format!(
                        "gst_pipewire_exit frames={emitted_frames} always_copy={always_copy} status={status:?} stderr={stderr_tail}"
                    ),
                );

                // Retry once with always-copy=true if DMA-BUF caps failed with 0 frames
                if emitted_frames == 0 && !always_copy && backup_fd >= 0 {
                    always_copy = true;
                    let retry_fd = backup_fd;
                    backup_fd = -1;
                    match spawn_gst_process(retry_fd, node_id, sw, sh, true) {
                        Ok(mut next_child) => {
                            if let Some(next_out) = next_child.stdout.take() {
                                stderr_handle =
                                    spawn_gst_stderr_tail_reader(next_child.stderr.take());
                                stdout = next_out;
                                child = next_child;
                                continue;
                            } else {
                                let _ = next_child.kill();
                                let _ = next_child.wait();
                                set_last_capture_error(Some(
                                    "Wayland PipeWire retry stdout missing".to_string(),
                                ));
                                shutdown.store(true, Ordering::SeqCst);
                                break;
                            }
                        }
                        Err(e) => {
                            set_last_capture_error(Some(format!(
                                "Wayland PipeWire retry failed: {e}"
                            )));
                            shutdown.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                }

                let err_msg = if stderr_tail.is_empty() {
                    format!("Wayland PipeWire capture exited unexpectedly (frames={emitted_frames})")
                } else {
                    format!("Wayland PipeWire capture error: {stderr_tail}")
                };
                set_last_capture_error(Some(err_msg));
                shutdown.store(true, Ordering::SeqCst);
                break;
            }

            if backup_fd >= 0 {
                unsafe { libc::close(backup_fd) };
            }
        }));
    });
    Ok(())
}

async fn run_remote_desktop_portal_attempt(
    saved_token: Option<&str>,
    latest_frame: &Arc<Mutex<Option<CapturedBgra>>>,
    frame_seq: &Arc<AtomicU64>,
    dimensions: &Arc<Mutex<(u32, u32)>>,
    shutdown: &Arc<AtomicBool>,
    input_rx: &mut mpsc::UnboundedReceiver<WaylandCmd>,
    init_tx: &std::sync::mpsc::SyncSender<Result<Option<String>, String>>,
) -> Result<(), String> {
    let rd = RemoteDesktop::new()
        .await
        .map_err(|e| format!("RemoteDesktop portal unavailable: {e}"))?;
    let sc = Screencast::new()
        .await
        .map_err(|e| format!("Screencast portal unavailable: {e}"))?;

    let session = rd
        .create_session(Default::default())
        .await
        .map_err(|e| format!("Wayland portal create_session: {e}"))?;

    let mut dev_opts = ashpd::desktop::remote_desktop::SelectDevicesOptions::default()
        .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
        .set_persist_mode(PersistMode::ExplicitlyRevoked);
    if let Some(tok) = saved_token {
        if !tok.trim().is_empty() {
            dev_opts = dev_opts.set_restore_token(tok);
        }
    }
    rd.select_devices(&session, dev_opts)
        .await
        .map_err(|e| format!("Wayland portal select_devices: {e}"))?
        .response()
        .map_err(|e| format!("Wayland portal select_devices resp: {e}"))?;

    // Per XDG Desktop Portal v2 spec, persistence (persist_mode / restore_token) for combined
    // RemoteDesktop + ScreenCast sessions MUST only be set on RemoteDesktop.SelectDevices,
    // never on ScreenCast.SelectSources (xdg-desktop-portal-gnome rejects it otherwise).
    let sc_opts = ashpd::desktop::screencast::SelectSourcesOptions::default()
        .set_sources(SourceType::MONITOR)
        .set_cursor_mode(CursorMode::EMBEDDED)
        .set_multiple(false);
    sc.select_sources(&session, sc_opts)
        .await
        .map_err(|e| format!("Wayland portal select_sources: {e}"))?
        .response()
        .map_err(|e| format!("Wayland portal select_sources resp: {e}"))?;

    let selected = rd
        .start(&session, None, Default::default())
        .await
        .map_err(|e| format!("Wayland portal remote_desktop start: {e}"))?
        .response()
        .map_err(|e| format!("Wayland portal remote_desktop start resp: {e}"))?;

    let devices = selected.devices();
    let has_pointer = devices.contains(DeviceType::POINTER);
    let has_keyboard = devices.contains(DeviceType::KEYBOARD);
    if (!has_pointer || !has_keyboard) && saved_token.is_some() {
        let _ = session.close().await;
        let _ = update_wayland_restore_token("");
        return Err(
            "Stored Wayland restore token lacked pointer or keyboard permission".to_string(),
        );
    }

    let warning = if has_pointer && has_keyboard {
        if let Some(new_tok) = selected.restore_token() {
            let _ = update_wayland_restore_token(new_tok);
        }
        None
    } else {
        let missing = match (has_pointer, has_keyboard) {
            (false, false) => "mouse and keyboard",
            (false, true) => "mouse",
            (true, false) => "keyboard",
            (true, true) => "",
        };
        Some(format!(
            "Wayland RemoteDesktop started without {missing} control permission. Re-share screen and allow remote control in the system dialog."
        ))
    };

    let stream = selected
        .streams()
        .first()
        .ok_or_else(|| "No PipeWire stream returned by Wayland portal".to_string())?;
    let node_id = stream.pipe_wire_node_id();
    let (logical_w, logical_h) = stream
        .size()
        .map(|(w, h)| (w.max(1) as f64, h.max(1) as f64))
        .unwrap_or((1920.0, 1080.0));
    let raw_w = (logical_w.round() as u32).max(320);
    let raw_h = (logical_h.round() as u32).max(240);
    let sw = (raw_w + 1) & !1;
    let sh = (raw_h + 1) & !1;
    if let Ok(mut d) = dimensions.lock() {
        *d = (sw, sh);
    }

    let pw_fd = sc
        .open_pipe_wire_remote(&session, Default::default())
        .await
        .map_err(|e| format!("Wayland portal open_pipe_wire_remote: {e}"))?;
    let raw_fd = pw_fd.into_raw_fd();

    spawn_gst_pipewire_reader(
        raw_fd,
        node_id,
        sw,
        sh,
        latest_frame.clone(),
        frame_seq.clone(),
        shutdown.clone(),
    )?;

    let _ = init_tx.send(Ok(warning));

    while !shutdown.load(Ordering::SeqCst) {
        match tokio::time::timeout(Duration::from_millis(200), input_rx.recv()).await {
            Ok(Some(cmd)) => match cmd {
                WaylandCmd::MouseMove { x_norm, y_norm } => {
                    let px = x_norm.clamp(0.0, 1.0) * (logical_w - 1.0).max(1.0);
                    let py = y_norm.clamp(0.0, 1.0) * (logical_h - 1.0).max(1.0);
                    let _ = rd
                        .notify_pointer_motion_absolute(
                            &session,
                            node_id,
                            px,
                            py,
                            Default::default(),
                        )
                        .await;
                }
                WaylandCmd::MouseButton { evdev_btn, down } => {
                    let state = if down {
                        KeyState::Pressed
                    } else {
                        KeyState::Released
                    };
                    let _ = rd
                        .notify_pointer_button(&session, evdev_btn, state, Default::default())
                        .await;
                }
                WaylandCmd::Wheel { axis, steps } => {
                    let _ = rd
                        .notify_pointer_axis_discrete(&session, axis, steps, Default::default())
                        .await;
                }
                WaylandCmd::KeyCode { evdev_code, down } => {
                    let state = if down {
                        KeyState::Pressed
                    } else {
                        KeyState::Released
                    };
                    let _ = rd
                        .notify_keyboard_keycode(&session, evdev_code, state, Default::default())
                        .await;
                }
                WaylandCmd::KeySym { keysym, down } => {
                    let state = if down {
                        KeyState::Pressed
                    } else {
                        KeyState::Released
                    };
                    let _ = rd
                        .notify_keyboard_keysym(&session, keysym, state, Default::default())
                        .await;
                }
            },
            Ok(None) => break,
            Err(_) => {}
        }
    }

    let _ = session.close().await;
    Ok(())
}

async fn run_screencast_only_portal(
    reason: &str,
    latest_frame: &Arc<Mutex<Option<CapturedBgra>>>,
    frame_seq: &Arc<AtomicU64>,
    dimensions: &Arc<Mutex<(u32, u32)>>,
    shutdown: &Arc<AtomicBool>,
    init_tx: &std::sync::mpsc::SyncSender<Result<Option<String>, String>>,
) -> Result<(), String> {
    let sc = Screencast::new()
        .await
        .map_err(|e| format!("Wayland screencast portal unavailable: {e}"))?;
    let session = sc
        .create_session(Default::default())
        .await
        .map_err(|e| format!("Wayland screencast create_session: {e}"))?;

    let sc_opts = ashpd::desktop::screencast::SelectSourcesOptions::default()
        .set_sources(SourceType::MONITOR)
        .set_cursor_mode(CursorMode::EMBEDDED)
        .set_multiple(false)
        .set_persist_mode(PersistMode::DoNot);
    sc.select_sources(&session, sc_opts)
        .await
        .map_err(|e| format!("Wayland screencast select_sources: {e}"))?
        .response()
        .map_err(|e| format!("Wayland screencast select_sources resp: {e}"))?;

    let selected = sc
        .start(&session, None, Default::default())
        .await
        .map_err(|e| format!("Wayland screencast start: {e}"))?
        .response()
        .map_err(|e| format!("Wayland screencast start resp: {e}"))?;

    let stream = selected
        .streams()
        .first()
        .ok_or_else(|| "No PipeWire stream returned by Screencast portal".to_string())?;
    let node_id = stream.pipe_wire_node_id();
    let (raw_w, raw_h) = stream
        .size()
        .map(|(w, h)| (w.max(320) as u32, h.max(240) as u32))
        .unwrap_or((1920, 1080));
    let sw = (raw_w + 1) & !1;
    let sh = (raw_h + 1) & !1;
    if let Ok(mut d) = dimensions.lock() {
        *d = (sw, sh);
    }

    let pw_fd = sc
        .open_pipe_wire_remote(&session, Default::default())
        .await
        .map_err(|e| format!("Wayland screencast open_pipe_wire_remote: {e}"))?;
    let raw_fd = pw_fd.into_raw_fd();

    spawn_gst_pipewire_reader(
        raw_fd,
        node_id,
        sw,
        sh,
        latest_frame.clone(),
        frame_seq.clone(),
        shutdown.clone(),
    )?;

    let _ = init_tx.send(Ok(Some(format!(
        "Wayland RemoteDesktop unavailable ({reason}) — running in view-only mode (mouse/keyboard disabled)."
    ))));

    while !shutdown.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let _ = session.close().await;
    Ok(())
}

fn ensure_wayland_session_started() -> Result<WaylandHandle, String> {
    let lock = WAYLAND_STATE.get_or_init(|| Mutex::new(None));
    {
        let guard = lock.lock().map_err(|_| "wayland lock poisoned".to_string())?;
        if let Some(h) = guard.as_ref() {
            if !h.shutdown.load(Ordering::SeqCst) {
                return Ok(h.clone());
            }
        }
    }

    let gst_ok = Command::new("gst-launch-1.0")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !gst_ok {
        return Err(
            "gst-launch-1.0 missing. Install: sudo apt install -y gstreamer1.0-tools gstreamer1.0-pipewire gstreamer1.0-plugins-base"
                .to_string(),
        );
    }

    let h_rt = crate::platform::tokio_handle()
        .ok_or_else(|| "Tokio runtime handle not initialized".to_string())?;

    let latest_frame: Arc<Mutex<Option<CapturedBgra>>> = Arc::new(Mutex::new(None));
    let frame_seq = Arc::new(AtomicU64::new(0));
    let dimensions = Arc::new(Mutex::new((1920u32, 1080u32)));
    let shutdown = Arc::new(AtomicBool::new(false));
    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<WaylandCmd>();

    let handle = WaylandHandle {
        latest_frame: latest_frame.clone(),
        frame_seq: frame_seq.clone(),
        dimensions: dimensions.clone(),
        input_tx,
        shutdown: shutdown.clone(),
    };

    if let Ok(mut guard) = lock.lock() {
        *guard = Some(handle.clone());
    }

    let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<Result<Option<String>, String>>(1);

    h_rt.spawn(async move {
        let saved_token = load_or_init_config()
            .wayland_restore_token
            .filter(|t| !t.trim().is_empty());

        let mut portal_res = run_remote_desktop_portal_attempt(
            saved_token.as_deref(),
            &latest_frame,
            &frame_seq,
            &dimensions,
            &shutdown,
            &mut input_rx,
            &init_tx,
        )
        .await;

        // If a stale restore token was rejected by the portal, clear it and prompt cleanly once
        if portal_res.is_err() && saved_token.is_some() && !shutdown.load(Ordering::SeqCst) {
            let _ = update_wayland_restore_token("");
            portal_res = run_remote_desktop_portal_attempt(
                None,
                &latest_frame,
                &frame_seq,
                &dimensions,
                &shutdown,
                &mut input_rx,
                &init_tx,
            )
            .await;
        }

        // Fall back to Screencast-only portal if RemoteDesktop portal is unsupported on this compositor
        if let Err(ref rd_err) = portal_res {
            if !shutdown.load(Ordering::SeqCst) {
                if let Ok(()) = run_screencast_only_portal(
                    rd_err,
                    &latest_frame,
                    &frame_seq,
                    &dimensions,
                    &shutdown,
                    &init_tx,
                )
                .await
                {
                    portal_res = Ok(());
                }
            }
        }

        if let Err(err) = portal_res {
            shutdown.store(true, Ordering::SeqCst);
            let _ = init_tx.send(Err(err));
        }
    });

    match init_rx.recv_timeout(Duration::from_secs(60)) {
        Ok(Ok(warning)) => {
            set_last_capture_error(warning);
            Ok(handle)
        }
        Ok(Err(e)) => {
            crate::diag_log::log_line("HOST", &format!("wayland_portal_err={e}"));
            if let Ok(mut guard) = lock.lock() {
                if let Some(wh) = guard.take() {
                    wh.shutdown.store(true, Ordering::SeqCst);
                }
            }
            Err(e)
        }
        Err(_) => {
            crate::diag_log::log_line("HOST", "wayland_portal_timeout_60s");
            if let Ok(mut guard) = lock.lock() {
                if let Some(wh) = guard.take() {
                    wh.shutdown.store(true, Ordering::SeqCst);
                }
            }
            Err("Wayland portal authorization timed out (60s)".to_string())
        }
    }
}

fn connect_x11_capture() -> Option<(RustConnection, xproto::Window, (u16, u16))> {
    let (conn, sn) = x11rb::connect(None).ok()?;
    let screen = &conn.setup().roots[sn];
    let root = screen.root;
    let fallback_dims = (screen.width_in_pixels.max(1), screen.height_in_pixels.max(1));
    let dims = conn
        .get_geometry(root)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|g| (g.width.max(1), g.height.max(1)))
        .unwrap_or(fallback_dims);
    Some((conn, root, dims))
}

pub struct ScreenCapturer {
    monitor: MonitorDescriptor,
    wayland: Option<WaylandHandle>,
    last_wayland_seq: u64,
    x11: Option<(RustConnection, xproto::Window, (u16, u16))>,
}

impl ScreenCapturer {
    pub fn new(monitor: MonitorDescriptor) -> Self {
        let (wayland, x11) = if is_wayland_session() {
            match ensure_wayland_session_started() {
                Ok(wh) => (Some(wh), None),
                Err(err) => {
                    set_last_capture_error(Some(err));
                    (None, None)
                }
            }
        } else {
            let x11_conn = connect_x11_capture();
            if x11_conn.is_none() {
                set_last_capture_error(Some("Failed to connect to X11 display".to_string()));
            }
            (None, x11_conn)
        };
        Self {
            monitor,
            wayland,
            last_wayland_seq: 0,
            x11,
        }
    }

    pub fn switch_monitor(&mut self, monitor: MonitorDescriptor) {
        self.monitor = monitor;
        if let Some((conn, root, dims)) = &mut self.x11 {
            if let Ok(Ok(geom)) = conn.get_geometry(*root).map(|c| c.reply()) {
                *dims = (geom.width.max(1), geom.height.max(1));
            }
        }
    }

    pub fn capture_bgra(&mut self, _timeout_ms: u32) -> Result<CapturedBgra, String> {
        if let Some(wh) = &self.wayland {
            if !wh.shutdown.load(Ordering::SeqCst) {
                let seq = wh.frame_seq.load(Ordering::Acquire);
                if seq > 0 {
                    if let Ok(g) = wh.latest_frame.lock() {
                        if let Some(mut frame) = g.clone() {
                            frame.is_duplicate = seq == self.last_wayland_seq;
                            self.last_wayland_seq = seq;
                            return Ok(frame);
                        }
                    }
                }
                return Err("Waiting for first Wayland PipeWire frame".to_string());
            }
            return Err("Wayland screen-share session closed".to_string());
        }

        if self.x11.is_none() && !is_wayland_session() {
            self.x11 = connect_x11_capture();
        }

        if self.x11.is_some() {
            for attempt in 0..2 {
                let Some((conn, root, root_dims)) = &mut self.x11 else {
                    break;
                };
                if attempt == 1 {
                    if let Ok(Ok(geom)) = conn.get_geometry(*root).map(|c| c.reply()) {
                        *root_dims = (geom.width.max(1), geom.height.max(1));
                    }
                }
                let Some((rx, ry, rw, rh)) = clamp_x11_capture_rect(
                    self.monitor.x,
                    self.monitor.y,
                    self.monitor.width,
                    self.monitor.height,
                    root_dims.0,
                    root_dims.1,
                ) else {
                    if attempt == 0 {
                        continue;
                    }
                    return Err("X11 monitor rectangle outside root window bounds".to_string());
                };

                match conn
                    .get_image(ImageFormat::Z_PIXMAP, *root, rx, ry, rw, rh, !0)
                    .map_err(|e| format!("X11 GetImage send failed: {e}"))
                    .and_then(|c| c.reply().map_err(|e| format!("X11 GetImage reply failed: {e}")))
                {
                    Ok(reply) => {
                        let stride =
                            validate_x11_bgra_reply(reply.depth, reply.data.len(), rw, rh)?;
                        return Ok(CapturedBgra {
                            width: rw as u32,
                            height: rh as u32,
                            stride,
                            data: reply.data,
                            is_duplicate: false,
                        });
                    }
                    Err(e) if attempt == 0 => {
                        crate::diag_log::log_line("HOST", &format!("x11_capture_reconnect err={e}"));
                        self.x11 = connect_x11_capture();
                        if self.x11.is_none() {
                            return Err(e);
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
        }

        Err("No Linux display capture backend available".to_string())
    }
}

fn active_wayland_handle() -> Option<WaylandHandle> {
    if !is_wayland_session() {
        return None;
    }
    let lock = WAYLAND_STATE.get()?;
    let guard = lock.lock().ok()?;
    let wh = guard.as_ref()?;
    if wh.shutdown.load(Ordering::SeqCst) {
        None
    } else {
        Some(wh.clone())
    }
}

type X11InputConn = (
    RustConnection,
    xproto::Window,
    (u16, u16),
    HashMap<u32, Vec<X11KeysymMatch>>,
);

fn connect_x11_input() -> Option<X11InputConn> {
    let (conn, sn) = x11rb::connect(None).ok()?;
    let screen = &conn.setup().roots[sn];
    let root = screen.root;
    let fallback_dims = (screen.width_in_pixels.max(1), screen.height_in_pixels.max(1));
    let dims = conn
        .get_geometry(root)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|g| (g.width.max(1), g.height.max(1)))
        .unwrap_or(fallback_dims);
    let min_kc = conn.setup().min_keycode;
    let max_kc = conn.setup().max_keycode;
    let mut keysym_map = HashMap::new();
    if let Ok(cookie) =
        conn.get_keyboard_mapping(min_kc, max_kc.wrapping_sub(min_kc).saturating_add(1))
    {
        if let Ok(reply) = cookie.reply() {
            keysym_map = build_x11_keysym_table(min_kc, reply.keysyms_per_keycode, &reply.keysyms);
        }
    }
    Some((conn, root, dims, keysym_map))
}

fn x11_conn() -> &'static Mutex<Option<X11InputConn>> {
    static CONN: OnceLock<Mutex<Option<X11InputConn>>> = OnceLock::new();
    CONN.get_or_init(|| Mutex::new(connect_x11_input()))
}

pub fn inject_mouse_move(x_norm: f64, y_norm: f64) {
    if !is_control_authorized() {
        return;
    }
    if let Some(wh) = active_wayland_handle() {
        let _ = wh.input_tx.send(WaylandCmd::MouseMove { x_norm, y_norm });
        return;
    }
    let mon = get_selected_monitor();
    if let Ok(mut guard) = x11_conn().lock() {
        if guard.is_none() {
            *guard = connect_x11_input();
        }
        if let Some((conn, root, dims, _)) = guard.as_ref() {
            let (px, py) = clamp_pointer_to_bounds(
                x_norm,
                y_norm,
                mon.x,
                mon.y,
                mon.width,
                mon.height,
                Some((0, 0, dims.0 as i32, dims.1 as i32)),
            );
            let ax = px.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            let ay = py.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            let actual = conn
                .query_pointer(*root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| (r.root_x as i32, r.root_y as i32));
            let decision = mouse_arbitrator()
                .lock()
                .map(|mut arb| {
                    arb.check_remote_event(actual, Some((ax as i32, ay as i32)), false)
                })
                .unwrap_or(MouseArbitration::Allow);
            if decision != MouseArbitration::Allow {
                return;
            }
            let _ = conn.xtest_fake_input(6, 0, x11rb::CURRENT_TIME, *root, ax, ay, 0);
            if conn.flush().is_err() {
                *guard = None;
            }
        }
    }
}

pub fn inject_mouse_button(button: &str, down: bool, x_norm: f64, y_norm: f64) {
    if !is_control_authorized() {
        return;
    }
    if let Some(wh) = active_wayland_handle() {
        let _ = wh.input_tx.send(WaylandCmd::MouseMove { x_norm, y_norm });
        let evdev_btn = match button {
            "right" => 0x111,
            "middle" => 0x112,
            _ => 0x110,
        };
        let _ = wh.input_tx.send(WaylandCmd::MouseButton { evdev_btn, down });
        return;
    }
    let mon = get_selected_monitor();
    let xbtn = match button {
        "middle" => 2u8,
        "right" => 3u8,
        _ => 1u8,
    };
    let ev_type = if down { 4u8 } else { 5u8 };
    if let Ok(mut guard) = x11_conn().lock() {
        if guard.is_none() {
            *guard = connect_x11_input();
        }
        if let Some((conn, root, dims, _)) = guard.as_ref() {
            let (px, py) = clamp_pointer_to_bounds(
                x_norm,
                y_norm,
                mon.x,
                mon.y,
                mon.width,
                mon.height,
                Some((0, 0, dims.0 as i32, dims.1 as i32)),
            );
            let ax = px.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            let ay = py.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            let actual = conn
                .query_pointer(*root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| (r.root_x as i32, r.root_y as i32));
            let decision = mouse_arbitrator()
                .lock()
                .map(|mut arb| {
                    arb.check_remote_event(actual, Some((ax as i32, ay as i32)), !down)
                })
                .unwrap_or(MouseArbitration::Allow);
            if decision == MouseArbitration::Yield {
                return;
            }
            if decision == MouseArbitration::Allow {
                let _ = conn.xtest_fake_input(6, 0, x11rb::CURRENT_TIME, *root, ax, ay, 0);
            }
            let _ = conn.xtest_fake_input(ev_type, xbtn, x11rb::CURRENT_TIME, *root, 0, 0, 0);
            if conn.flush().is_err() {
                *guard = None;
            }
        }
    }
}

pub fn inject_mouse_wheel(delta_x: f64, delta_y: f64) {
    if !is_control_authorized() {
        return;
    }
    if let Some(wh) = active_wayland_handle() {
        if delta_y.abs() > 0.01 {
            let steps = if delta_y > 0.0 { 1 } else { -1 };
            let _ = wh.input_tx.send(WaylandCmd::Wheel {
                axis: Axis::Vertical,
                steps,
            });
        }
        if delta_x.abs() > 0.01 {
            let steps = if delta_x > 0.0 { 1 } else { -1 };
            let _ = wh.input_tx.send(WaylandCmd::Wheel {
                axis: Axis::Horizontal,
                steps,
            });
        }
        return;
    }
    if let Ok(mut guard) = x11_conn().lock() {
        if guard.is_none() {
            *guard = connect_x11_input();
        }
        if let Some((conn, root, _, _)) = guard.as_ref() {
            let actual = conn
                .query_pointer(*root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| (r.root_x as i32, r.root_y as i32));
            let decision = mouse_arbitrator()
                .lock()
                .map(|mut arb| arb.check_remote_event(actual, None, false))
                .unwrap_or(MouseArbitration::Allow);
            if decision != MouseArbitration::Allow {
                return;
            }
            if delta_y.abs() > 0.01 {
                let btn = if delta_y < 0.0 { 4u8 } else { 5u8 };
                let _ = conn.xtest_fake_input(4, btn, x11rb::CURRENT_TIME, *root, 0, 0, 0);
                let _ = conn.xtest_fake_input(5, btn, x11rb::CURRENT_TIME, *root, 0, 0, 0);
            }
            if delta_x.abs() > 0.01 {
                let btn = if delta_x < 0.0 { 6u8 } else { 7u8 };
                let _ = conn.xtest_fake_input(4, btn, x11rb::CURRENT_TIME, *root, 0, 0, 0);
                let _ = conn.xtest_fake_input(5, btn, x11rb::CURRENT_TIME, *root, 0, 0, 0);
            }
            if conn.flush().is_err() {
                *guard = None;
            }
        }
    }
}

/// Maps DOM KeyboardEvent `code` to standard Linux evdev keycode (X11 keycode = evdev + 8).
fn dom_code_to_evdev(code: &str) -> Option<i32> {
    Some(match code {
        "Escape" => 1,
        "Digit1" => 2,
        "Digit2" => 3,
        "Digit3" => 4,
        "Digit4" => 5,
        "Digit5" => 6,
        "Digit6" => 7,
        "Digit7" => 8,
        "Digit8" => 9,
        "Digit9" => 10,
        "Digit0" => 11,
        "Minus" => 12,
        "Equal" => 13,
        "Backspace" => 14,
        "Tab" => 15,
        "KeyQ" => 16,
        "KeyW" => 17,
        "KeyE" => 18,
        "KeyR" => 19,
        "KeyT" => 20,
        "KeyY" => 21,
        "KeyU" => 22,
        "KeyI" => 23,
        "KeyO" => 24,
        "KeyP" => 25,
        "BracketLeft" => 26,
        "BracketRight" => 27,
        "Enter" => 28,
        "ControlLeft" => 29,
        "KeyA" => 30,
        "KeyS" => 31,
        "KeyD" => 32,
        "KeyF" => 33,
        "KeyG" => 34,
        "KeyH" => 35,
        "KeyJ" => 36,
        "KeyK" => 37,
        "KeyL" => 38,
        "Semicolon" => 39,
        "Quote" => 40,
        "Backquote" => 41,
        "ShiftLeft" => 42,
        "Backslash" => 43,
        "KeyZ" => 44,
        "KeyX" => 45,
        "KeyC" => 46,
        "KeyV" => 47,
        "KeyB" => 48,
        "KeyN" => 49,
        "KeyM" => 50,
        "Comma" => 51,
        "Period" => 52,
        "Slash" => 53,
        "ShiftRight" => 54,
        "AltLeft" => 56,
        "Space" => 57,
        "CapsLock" => 58,
        "F1" => 59,
        "F2" => 60,
        "F3" => 61,
        "F4" => 62,
        "F5" => 63,
        "F6" => 64,
        "F7" => 65,
        "F8" => 66,
        "F9" => 67,
        "F10" => 68,
        "F11" => 87,
        "F12" => 88,
        "NumpadEnter" => 96,
        "ControlRight" => 97,
        "AltRight" => 100,
        "Home" => 102,
        "ArrowUp" => 103,
        "PageUp" => 104,
        "ArrowLeft" => 105,
        "ArrowRight" => 106,
        "End" => 107,
        "ArrowDown" => 108,
        "PageDown" => 109,
        "Insert" => 110,
        "Delete" => 111,
        "MetaLeft" => 125,
        "MetaRight" => 126,
        _ => return None,
    })
}

fn is_modifier_code(code: &str) -> bool {
    matches!(
        code,
        "ControlLeft"
            | "ControlRight"
            | "AltLeft"
            | "AltRight"
            | "ShiftLeft"
            | "ShiftRight"
            | "MetaLeft"
            | "MetaRight"
    )
}

fn resolve_effective_key_mods(
    shortcuts: &mut HashMap<String, (bool, bool, bool, bool)>,
    code: &str,
    down: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    meta: bool,
) -> (bool, bool, bool, bool) {
    if is_modifier_code(code) {
        return (false, false, false, false);
    }
    if down {
        if ctrl || alt || meta {
            shortcuts.insert(code.to_string(), (ctrl, alt, shift, meta));
        }
        (ctrl, alt, shift, meta)
    } else if let Some((pc, pa, ps, pm)) = shortcuts.remove(code) {
        (ctrl || pc, alt || pa, shift || ps, meta || pm)
    } else {
        (ctrl, alt, shift, meta)
    }
}

pub fn inject_key_event(
    code: &str,
    key: &str,
    down: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    meta: bool,
) {
    if !is_control_authorized() {
        return;
    }
    let is_mod_key = is_modifier_code(code);
    let (eff_ctrl, eff_alt, eff_shift, eff_meta) = active_shortcut_mods()
        .lock()
        .map(|mut map| resolve_effective_key_mods(&mut map, code, down, ctrl, alt, shift, meta))
        .unwrap_or((ctrl, alt, shift, meta));

    let has_shortcut_mod = eff_ctrl || eff_alt || eff_meta;
    if !is_mod_key && !has_shortcut_mod && key.chars().count() == 1 {
        if down {
            inject_text(key);
        }
        return;
    }
    let Some(evdev_code) = dom_code_to_evdev(code) else {
        return;
    };
    let mut mod_evdev: Vec<i32> = Vec::new();
    if !is_mod_key {
        if eff_ctrl {
            mod_evdev.push(29);
        }
        if eff_alt {
            mod_evdev.push(56);
        }
        if eff_shift {
            mod_evdev.push(42);
        }
        if eff_meta {
            mod_evdev.push(125);
        }
    }

    if let Ok(mut held) = held_mod_evdev().lock() {
        if is_mod_key {
            if down {
                held.insert(evdev_code);
            } else {
                held.remove(&evdev_code);
            }
        } else if down {
            for &mc in &mod_evdev {
                held.insert(mc);
            }
        } else {
            for &mc in &mod_evdev {
                held.remove(&mc);
            }
        }
    }

    let mut seq: Vec<(i32, bool)> = Vec::with_capacity(mod_evdev.len() + 1);
    if down {
        for &mc in &mod_evdev {
            seq.push((mc, true));
        }
        seq.push((evdev_code, true));
    } else {
        seq.push((evdev_code, false));
        for &mc in mod_evdev.iter().rev() {
            seq.push((mc, false));
        }
    }

    if let Some(wh) = active_wayland_handle() {
        for (kc, kd) in seq {
            let _ = wh.input_tx.send(WaylandCmd::KeyCode {
                evdev_code: kc,
                down: kd,
            });
        }
        return;
    }
    if let Ok(mut guard) = x11_conn().lock() {
        if guard.is_none() {
            *guard = connect_x11_input();
        }
        if let Some((conn, root, _, _)) = guard.as_ref() {
            for (kc, kd) in seq {
                let x11_kc = (kc + 8) as u8;
                let ev_type = if kd { 2u8 } else { 3u8 };
                let _ =
                    conn.xtest_fake_input(ev_type, x11_kc, x11rb::CURRENT_TIME, *root, 0, 0, 0);
            }
            if conn.flush().is_err() {
                *guard = None;
            }
        }
    }
}

/// Maps printable ASCII characters (`0x20..=0x7E`, plus `\n`/`\t`) to `(evdev_code, needs_shift)`.
fn ascii_to_evdev(ch: char) -> Option<(i32, bool)> {
    Some(match ch {
        ' ' => (57, false),
        '\n' | '\r' => (28, false),
        '\t' => (15, false),
        '1' => (2, false),
        '!' => (2, true),
        '2' => (3, false),
        '@' => (3, true),
        '3' => (4, false),
        '#' => (4, true),
        '4' => (5, false),
        '$' => (5, true),
        '5' => (6, false),
        '%' => (6, true),
        '6' => (7, false),
        '^' => (7, true),
        '7' => (8, false),
        '&' => (8, true),
        '8' => (9, false),
        '*' => (9, true),
        '9' => (10, false),
        '(' => (10, true),
        '0' => (11, false),
        ')' => (11, true),
        '-' => (12, false),
        '_' => (12, true),
        '=' => (13, false),
        '+' => (13, true),
        '[' => (26, false),
        '{' => (26, true),
        ']' => (27, false),
        '}' => (27, true),
        ';' => (39, false),
        ':' => (39, true),
        '\'' => (40, false),
        '"' => (40, true),
        '`' => (41, false),
        '~' => (41, true),
        '\\' => (43, false),
        '|' => (43, true),
        ',' => (51, false),
        '<' => (51, true),
        '.' => (52, false),
        '>' => (52, true),
        '/' => (53, false),
        '?' => (53, true),
        'a'..='z' => {
            let code = match ch {
                'a' => 30, 'b' => 48, 'c' => 46, 'd' => 32, 'e' => 18, 'f' => 33, 'g' => 34,
                'h' => 35, 'i' => 23, 'j' => 36, 'k' => 37, 'l' => 38, 'm' => 50, 'n' => 49,
                'o' => 24, 'p' => 25, 'q' => 16, 'r' => 19, 's' => 31, 't' => 20, 'u' => 22,
                'v' => 47, 'w' => 17, 'x' => 45, 'y' => 21, 'z' => 44,
                _ => return None,
            };
            (code, false)
        }
        'A'..='Z' => {
            let lower = ch.to_ascii_lowercase();
            let (code, _) = ascii_to_evdev(lower)?;
            (code, true)
        }
        _ => return None,
    })
}

/// Maps Unicode characters to X11/XKB keysyms, including Cyrillic (`0x06A1..=0x06FF`).
fn unicode_to_xkb_keysym(ch: char) -> i32 {
    match ch {
        '\u{0020}'..='\u{007E}' => ch as i32,
        'ё' => 0x06A3,
        'Ё' => 0x06B3,
        '№' => 0x06B0,
        'а'..='я' => match ch {
            'ю' => 0x06C0, 'а' => 0x06C1, 'б' => 0x06C2, 'ц' => 0x06C3,
            'д' => 0x06C4, 'е' => 0x06C5, 'ф' => 0x06C6, 'г' => 0x06C7,
            'х' => 0x06C8, 'и' => 0x06C9, 'й' => 0x06CA, 'к' => 0x06CB,
            'л' => 0x06CC, 'м' => 0x06CD, 'н' => 0x06CE, 'о' => 0x06CF,
            'п' => 0x06D0, 'я' => 0x06D1, 'р' => 0x06D2, 'с' => 0x06D3,
            'т' => 0x06D4, 'у' => 0x06D5, 'ж' => 0x06D6, 'в' => 0x06D7,
            'ь' => 0x06D8, 'ы' => 0x06D9, 'з' => 0x06DA, 'ш' => 0x06DB,
            'э' => 0x06DC, 'щ' => 0x06DD, 'ч' => 0x06DE, 'ъ' => 0x06DF,
            _ => 0x0100_0000 | (ch as i32),
        },
        'А'..='Я' => {
            let offset = (ch as u32) - ('А' as u32);
            let lower = char::from_u32(('а' as u32) + offset).unwrap_or(ch);
            let base = unicode_to_xkb_keysym(lower);
            if (0x06C0..=0x06DF).contains(&base) {
                base + 0x20
            } else {
                0x0100_0000 | (ch as i32)
            }
        }
        _ => 0x0100_0000 | (ch as i32),
    }
}

fn flush_x11_unmapped_text(conn: &RustConnection, root: xproto::Window, buf: &mut String) {
    if buf.is_empty() {
        return;
    }
    let _ = conn.flush();
    let xdotool_ok = Command::new("xdotool")
        .args(["type", "--clearmodifiers", "--delay", "0", "--", buf])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !xdotool_ok {
        for ch in buf.chars() {
            if let Some((evdev_code, needs_shift)) = ascii_to_evdev(ch) {
                let kc = (evdev_code + 8) as u8;
                if needs_shift {
                    let _ = conn.xtest_fake_input(
                        2,
                        X11_SHIFT_LEFT_KC,
                        x11rb::CURRENT_TIME,
                        root,
                        0,
                        0,
                        0,
                    );
                }
                let _ = conn.xtest_fake_input(2, kc, x11rb::CURRENT_TIME, root, 0, 0, 0);
                let _ = conn.xtest_fake_input(3, kc, x11rb::CURRENT_TIME, root, 0, 0, 0);
                if needs_shift {
                    let _ = conn.xtest_fake_input(
                        3,
                        X11_SHIFT_LEFT_KC,
                        x11rb::CURRENT_TIME,
                        root,
                        0,
                        0,
                        0,
                    );
                }
            }
        }
        let _ = conn.flush();
    }
    buf.clear();
}

pub fn inject_text(text: &str) {
    if !is_control_authorized() || text.is_empty() {
        return;
    }
    if let Some(wh) = active_wayland_handle() {
        for ch in text.chars() {
            if let Some((evdev_code, shift)) = ascii_to_evdev(ch) {
                if shift {
                    let _ = wh.input_tx.send(WaylandCmd::KeyCode {
                        evdev_code: 42,
                        down: true,
                    });
                }
                let _ = wh.input_tx.send(WaylandCmd::KeyCode {
                    evdev_code,
                    down: true,
                });
                let _ = wh.input_tx.send(WaylandCmd::KeyCode {
                    evdev_code,
                    down: false,
                });
                if shift {
                    let _ = wh.input_tx.send(WaylandCmd::KeyCode {
                        evdev_code: 42,
                        down: false,
                    });
                }
            } else {
                let sym = unicode_to_xkb_keysym(ch);
                let _ = wh.input_tx.send(WaylandCmd::KeySym {
                    keysym: sym,
                    down: true,
                });
                let _ = wh.input_tx.send(WaylandCmd::KeySym {
                    keysym: sym,
                    down: false,
                });
            }
        }
        return;
    }
    if let Ok(mut guard) = x11_conn().lock() {
        if guard.is_none() {
            *guard = connect_x11_input();
        }
        if let Some((conn, root, _, keysyms)) = guard.as_ref() {
            let active_group = conn
                .query_pointer(*root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| ((u16::from(r.mask) >> 13) & 0x03) as usize)
                .unwrap_or(0);
            let mut unmapped_buf = String::new();
            for ch in text.chars() {
                let sym = unicode_to_xkb_keysym(ch) as u32;
                if let Some((kc, needs_shift)) = lookup_x11_keysym_for_group(keysyms, sym, active_group)
                {
                    flush_x11_unmapped_text(conn, *root, &mut unmapped_buf);
                    if needs_shift {
                        let _ = conn.xtest_fake_input(
                            2,
                            X11_SHIFT_LEFT_KC,
                            x11rb::CURRENT_TIME,
                            *root,
                            0,
                            0,
                            0,
                        );
                    }
                    let _ = conn.xtest_fake_input(2, kc, x11rb::CURRENT_TIME, *root, 0, 0, 0);
                    let _ = conn.xtest_fake_input(3, kc, x11rb::CURRENT_TIME, *root, 0, 0, 0);
                    if needs_shift {
                        let _ = conn.xtest_fake_input(
                            3,
                            X11_SHIFT_LEFT_KC,
                            x11rb::CURRENT_TIME,
                            *root,
                            0,
                            0,
                            0,
                        );
                    }
                } else {
                    unmapped_buf.push(ch);
                }
            }
            flush_x11_unmapped_text(conn, *root, &mut unmapped_buf);
            if conn.flush().is_err() {
                *guard = None;
            }
        }
    }
}

pub fn read_clipboard_text() -> Option<String> {
    let lock = CLIPBOARD_HOLDER.get_or_init(|| Mutex::new(arboard::Clipboard::new().ok()));
    let mut guard = lock.lock().ok()?;
    if guard.is_none() {
        *guard = arboard::Clipboard::new().ok();
    }
    guard.as_mut()?.get_text().ok()
}

pub fn write_clipboard_text(text: &str) {
    let lock = CLIPBOARD_HOLDER.get_or_init(|| Mutex::new(arboard::Clipboard::new().ok()));
    if let Ok(mut guard) = lock.lock() {
        if guard.is_none() {
            *guard = arboard::Clipboard::new().ok();
        }
        if let Some(cb) = guard.as_mut() {
            let _ = cb.set_text(text.to_string());
        }
    }
}

pub fn spawn_emergency_hotkey_listener(_flag: Arc<AtomicBool>) {
    // On Linux X11/Wayland, in-window Ctrl+Alt+Shift+Esc and the green Host Stop button end the session cleanly.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_evdev_keymap_mappings() {
        assert_eq!(dom_code_to_evdev("Escape"), Some(1));
        assert_eq!(dom_code_to_evdev("Enter"), Some(28));
        assert_eq!(dom_code_to_evdev("KeyA"), Some(30));
        assert_eq!(dom_code_to_evdev("Space"), Some(57));
    }

    #[test]
    fn test_ascii_to_evdev_and_cyrillic_xkb_keysyms() {
        assert_eq!(ascii_to_evdev('a'), Some((30, false)));
        assert_eq!(ascii_to_evdev('A'), Some((30, true)));
        assert_eq!(ascii_to_evdev('!'), Some((2, true)));
        assert_eq!(ascii_to_evdev(' '), Some((57, false)));
        assert_eq!(ascii_to_evdev('\n'), Some((28, false)));

        assert_eq!(unicode_to_xkb_keysym('а'), 0x06C1);
        assert_eq!(unicode_to_xkb_keysym('А'), 0x06E1);
        assert_eq!(unicode_to_xkb_keysym('я'), 0x06D1);
        assert_eq!(unicode_to_xkb_keysym('Я'), 0x06F1);
        assert_eq!(unicode_to_xkb_keysym('ё'), 0x06A3);
        assert_eq!(unicode_to_xkb_keysym('Ё'), 0x06B3);
    }

    #[test]
    fn test_linux_x11_keymap_shift_and_modifier_release() {
        let keysyms = vec![
            0x0061, 0x0041, 0x06c6, 0x06e6, // keycode 38
        ];
        let table = build_x11_keysym_table(38, 4, &keysyms);
        assert_eq!(lookup_x11_keysym_for_group(&table, 0x0041, 0), Some((38, true)));
        assert_eq!(lookup_x11_keysym_for_group(&table, 0x06e6, 1), Some((38, true)));
        assert_eq!(lookup_x11_keysym_for_group(&table, 0x0061, 1), None);

        assert_eq!(validate_x11_bgra_reply(24, 640 * 480 * 4, 640, 480), Ok(640 * 4));
        assert!(validate_x11_bgra_reply(24, 100, 640, 480).is_err());

        let mut shortcuts = HashMap::new();
        assert_eq!(
            resolve_effective_key_mods(&mut shortcuts, "KeyV", true, true, false, false, false),
            (true, false, false, false)
        );
        assert_eq!(
            resolve_effective_key_mods(&mut shortcuts, "KeyV", false, false, false, false, false),
            (true, false, false, false)
        );
    }
}
