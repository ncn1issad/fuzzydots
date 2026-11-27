use fuzzywalls::wayland::{run_catcher_on_socket, BTN_RIGHT, CATCHER_NAMESPACE};
use std::io;
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::net::UnixListener as StdUnixListener;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::unix::AsyncFd;
use tokio::sync::{mpsc, watch};

struct ServerMsg {
    obj_id: u32,
    opcode: u16,
    payload: Vec<u8>,
    fds: Vec<RawFd>,
}

fn encode_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_ne_bytes());
}

fn encode_i32(buf: &mut Vec<u8>, v: i32) {
    buf.extend_from_slice(&v.to_ne_bytes());
}

fn encode_string(buf: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let len = (bytes.len() + 1) as u32;
    encode_u32(buf, len);
    buf.extend_from_slice(bytes);
    buf.push(0);
    let rem = (bytes.len() + 1) % 4;
    if rem != 0 {
        buf.resize(buf.len() + (4 - rem), 0);
    }
}

fn frame(obj_id: u32, opcode: u16, payload: &[u8]) -> Vec<u8> {
    let size = 8 + payload.len();
    let mut out = Vec::with_capacity(size);
    encode_u32(&mut out, obj_id);
    encode_u32(&mut out, ((size as u32) << 16) | u32::from(opcode));
    out.extend_from_slice(payload);
    out
}

fn read_u32(data: &[u8], pos: &mut usize) -> u32 {
    let v = u32::from_ne_bytes(data[*pos..*pos + 4].try_into().unwrap());
    *pos += 4;
    v
}

fn read_string(data: &[u8], pos: &mut usize) -> String {
    let len = read_u32(data, pos) as usize;
    let padded = (len + 3) & !3;
    let s = String::from_utf8_lossy(&data[*pos..*pos + len.saturating_sub(1)]).into_owned();
    *pos += padded;
    s
}

fn recv_raw(sock_fd: RawFd, buf: &mut [u8], fds_out: &mut Vec<RawFd>) -> io::Result<usize> {
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr() as *mut libc::c_void,
        iov_len: buf.len(),
    };
    let mut cmsg_space = [0u8; 256];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_space.as_mut_ptr() as *mut libc::c_void;
    msg.msg_controllen = cmsg_space.len() as _;

    let n = unsafe { libc::recvmsg(sock_fd, &mut msg, libc::MSG_CMSG_CLOEXEC) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }

    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let data_ptr = libc::CMSG_DATA(cmsg);
                let header_len = libc::CMSG_LEN(0) as usize;
                let total_len = (*cmsg).cmsg_len as usize;
                if total_len > header_len {
                    let count = (total_len - header_len) / std::mem::size_of::<RawFd>();
                    for i in 0..count {
                        let mut fd: RawFd = -1;
                        std::ptr::copy_nonoverlapping(
                            data_ptr.add(i * std::mem::size_of::<RawFd>()),
                            &mut fd as *mut RawFd as *mut u8,
                            std::mem::size_of::<RawFd>(),
                        );
                        if fd >= 0 {
                            fds_out.push(fd);
                        }
                    }
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }

    Ok(n as usize)
}

async fn send_all(fd: &AsyncFd<std::os::unix::net::UnixStream>, data: &[u8]) {
    let mut offset = 0;
    while offset < data.len() {
        let mut guard = fd.writable().await.unwrap();
        let raw = fd.get_ref().as_raw_fd();
        let res = guard.try_io(|_| {
            let n = unsafe {
                libc::send(
                    raw,
                    data[offset..].as_ptr() as *const libc::c_void,
                    data.len() - offset,
                    libc::MSG_NOSIGNAL,
                )
            };
            if n < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(n as usize)
            }
        });
        if let Ok(Ok(n)) = res {
            offset += n;
        }
    }
}

struct MockCompositor {
    fd: AsyncFd<std::os::unix::net::UnixStream>,
    buf: Vec<u8>,
    pending_fds: Vec<RawFd>,
}

impl MockCompositor {
    async fn next_msg(&mut self) -> ServerMsg {
        loop {
            if self.buf.len() >= 8 {
                let obj_id = u32::from_ne_bytes(self.buf[0..4].try_into().unwrap());
                let word1 = u32::from_ne_bytes(self.buf[4..8].try_into().unwrap());
                let size = (word1 >> 16) as usize;
                let opcode = (word1 & 0xffff) as u16;
                if self.buf.len() >= size {
                    let payload = self.buf[8..size].to_vec();
                    self.buf.drain(..size);
                    let fds = std::mem::take(&mut self.pending_fds);
                    return ServerMsg {
                        obj_id,
                        opcode,
                        payload,
                        fds,
                    };
                }
            }

            let mut chunk = [0u8; 4096];
            let mut guard = self.fd.readable().await.unwrap();
            let raw = self.fd.get_ref().as_raw_fd();
            let mut got_fds = Vec::new();
            let res = guard.try_io(|_| recv_raw(raw, &mut chunk, &mut got_fds));
            if let Ok(Ok(n)) = res {
                assert!(n > 0, "client disconnected unexpectedly");
                self.buf.extend_from_slice(&chunk[..n]);
                self.pending_fds.extend(got_fds);
            }
        }
    }

    async fn send_event(&self, obj_id: u32, opcode: u16, payload: &[u8]) {
        send_all(&self.fd, &frame(obj_id, opcode, payload)).await;
    }
}

async fn run_wire_protocol_scenario(advertise_viewporter: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let sock_path: PathBuf = tmp.path().join("wayland-test");
    let listener = StdUnixListener::bind(&sock_path).unwrap();
    listener.set_nonblocking(true).unwrap();
    // SAFETY: `listener` owns the Unix listener fd for the lifetime of `AsyncFd`.
    let async_listener = unsafe { AsyncFd::register(listener) }.unwrap();

    let (click_tx, mut click_rx) = mpsc::unbounded_channel();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let client_task = tokio::spawn(run_catcher_on_socket(
        sock_path.clone(),
        click_tx,
        shutdown_rx,
    ));

    // Accept client connection
    let stream = loop {
        let mut guard = async_listener.readable().await.unwrap();
        match guard.try_io(|inner| inner.get_ref().accept()) {
            Ok(Ok((s, _))) => break s,
            Ok(Err(e)) => panic!("accept failed: {e}"),
            Err(_) => continue,
        }
    };
    stream.set_nonblocking(true).unwrap();
    let mut server = MockCompositor {
        // SAFETY: `stream` owns the accepted Unix socket fd for the lifetime of `AsyncFd`.
        fd: unsafe { AsyncFd::register(stream) }.unwrap(),
        buf: Vec::new(),
        pending_fds: Vec::new(),
    };

    // Expect wl_display::get_registry and wl_display::sync
    let m1 = server.next_msg().await;
    assert_eq!((m1.obj_id, m1.opcode), (1, 1));
    let mut p = 0;
    let registry_id = read_u32(&m1.payload, &mut p);

    let m2 = server.next_msg().await;
    assert_eq!((m2.obj_id, m2.opcode), (1, 0));
    let mut p = 0;
    let sync_id = read_u32(&m2.payload, &mut p);

    // Advertise globals
    let mut globals: Vec<(u32, &str, u32)> = vec![
        (1, "wl_compositor", 4),
        (2, "wl_shm", 1),
        (3, "zwlr_layer_shell_v1", 4),
        (4, "wl_seat", 5),
        (5, "wl_output", 4),
        (6, "wp_cursor_shape_manager_v1", 1),
    ];
    if advertise_viewporter {
        globals.push((7, "wp_viewporter", 1));
    }

    for (name, iface, ver) in globals {
        let mut payload = Vec::new();
        encode_u32(&mut payload, name);
        encode_string(&mut payload, iface);
        encode_u32(&mut payload, ver);
        server.send_event(registry_id, 0, &payload).await;
    }

    // Complete initial sync
    let mut done_payload = Vec::new();
    encode_u32(&mut done_payload, 0);
    server.send_event(sync_id, 0, &done_payload).await;

    // Collect client binds and initial layer-surface setup
    let mut seat_id = 0u32;
    let mut output1_id = 0u32;
    let mut layer_shell_id = 0u32;
    let mut compositor_id = 0u32;
    let mut shm_id = 0u32;
    let mut first_surface_id = 0u32;
    let mut first_layer_surface_id = 0u32;
    let mut got_anchor_all = false;
    let mut got_exclusive_neg1 = false;
    let mut got_kb_none = false;
    let mut got_bottom_namespace = false;
    let mut got_shm_fd = false;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let msg = tokio::time::timeout(Duration::from_millis(500), server.next_msg())
            .await
            .expect("timed out waiting for Wayland client setup");
        for fd in &msg.fds {
            got_shm_fd = true;
            unsafe { libc::close(*fd) };
        }
        if msg.obj_id == registry_id && msg.opcode == 0 {
            let mut pos = 0;
            let _name = read_u32(&msg.payload, &mut pos);
            let iface = read_string(&msg.payload, &mut pos);
            let _ver = read_u32(&msg.payload, &mut pos);
            let new_id = read_u32(&msg.payload, &mut pos);
            match iface.as_str() {
                "wl_compositor" => compositor_id = new_id,
                "wl_shm" => shm_id = new_id,
                "zwlr_layer_shell_v1" => layer_shell_id = new_id,
                "wl_seat" => seat_id = new_id,
                "wl_output" => output1_id = new_id,
                _ => {}
            }
        } else if msg.obj_id == compositor_id && msg.opcode == 0 {
            let mut pos = 0;
            first_surface_id = read_u32(&msg.payload, &mut pos);
        } else if msg.obj_id == layer_shell_id && msg.opcode == 0 {
            let mut pos = 0;
            first_layer_surface_id = read_u32(&msg.payload, &mut pos);
            let _surf = read_u32(&msg.payload, &mut pos);
            let _out = read_u32(&msg.payload, &mut pos);
            let layer = read_u32(&msg.payload, &mut pos);
            let ns = read_string(&msg.payload, &mut pos);
            assert_eq!(layer, 1, "catcher must be on BOTTOM layer");
            assert_eq!(ns, CATCHER_NAMESPACE);
            got_bottom_namespace = true;
        } else if msg.obj_id == first_layer_surface_id && msg.opcode == 1 {
            let mut pos = 0;
            assert_eq!(read_u32(&msg.payload, &mut pos), 15);
            got_anchor_all = true;
        } else if msg.obj_id == first_layer_surface_id && msg.opcode == 2 {
            let mut pos = 0;
            assert_eq!(read_u32(&msg.payload, &mut pos) as i32, -1);
            got_exclusive_neg1 = true;
        } else if msg.obj_id == first_layer_surface_id && msg.opcode == 4 {
            let mut pos = 0;
            assert_eq!(read_u32(&msg.payload, &mut pos), 0);
            got_kb_none = true;
        } else if msg.obj_id == first_surface_id && msg.opcode == 6 && got_bottom_namespace {
            break;
        }
    }

    assert!(seat_id > 0 && output1_id > 0 && shm_id > 0);
    assert!(got_bottom_namespace && got_anchor_all && got_exclusive_neg1 && got_kb_none);
    if advertise_viewporter {
        assert!(got_shm_fd, "expected 1x1 transparent SHM fd via SCM_RIGHTS");
    }

    // Send wl_output::name("DP-1") and zwlr_layer_surface_v1::configure(serial=42, 1920, 1080)
    let mut name_payload = Vec::new();
    encode_string(&mut name_payload, "DP-1");
    server.send_event(output1_id, 4, &name_payload).await;

    let mut cfg_payload = Vec::new();
    encode_u32(&mut cfg_payload, 42);
    encode_u32(&mut cfg_payload, 1920);
    encode_u32(&mut cfg_payload, 1080);
    server
        .send_event(first_layer_surface_id, 0, &cfg_payload)
        .await;

    // Send wl_seat::capabilities(POINTER)
    let mut caps_payload = Vec::new();
    encode_u32(&mut caps_payload, 1);
    server.send_event(seat_id, 0, &caps_payload).await;

    // Wait for ack_configure(42), buffer attach + commit, and wl_seat::get_pointer
    let mut acked = false;
    let mut attached = false;
    let mut pointer_id = 0u32;
    let mut got_commit_after_attach = false;
    while !(acked && got_commit_after_attach && pointer_id > 0) {
        let msg = tokio::time::timeout(Duration::from_secs(2), server.next_msg())
            .await
            .expect("timed out waiting for configure ack / pointer bind");
        for fd in &msg.fds {
            got_shm_fd = true;
            unsafe { libc::close(*fd) };
        }
        if msg.obj_id == first_layer_surface_id && msg.opcode == 6 {
            let mut pos = 0;
            assert_eq!(read_u32(&msg.payload, &mut pos), 42);
            acked = true;
        } else if msg.obj_id == first_surface_id && msg.opcode == 1 {
            attached = true;
        } else if msg.obj_id == first_surface_id && msg.opcode == 6 && attached {
            got_commit_after_attach = true;
        } else if msg.obj_id == seat_id && msg.opcode == 0 {
            let mut pos = 0;
            pointer_id = read_u32(&msg.payload, &mut pos);
        }
    }
    assert!(got_shm_fd, "expected transparent SHM buffer fd");

    // Simulate pointer enter + motion + right-click on DP-1 catcher surface
    let mut enter_payload = Vec::new();
    encode_u32(&mut enter_payload, 100);
    encode_u32(&mut enter_payload, first_surface_id);
    encode_i32(&mut enter_payload, 100 * 256);
    encode_i32(&mut enter_payload, 200 * 256);
    server.send_event(pointer_id, 0, &enter_payload).await;

    let mut motion_payload = Vec::new();
    encode_u32(&mut motion_payload, 101);
    encode_i32(&mut motion_payload, 640 * 256);
    encode_i32(&mut motion_payload, 480 * 256);
    server.send_event(pointer_id, 2, &motion_payload).await;

    let mut btn_payload = Vec::new();
    encode_u32(&mut btn_payload, 102);
    encode_u32(&mut btn_payload, 103);
    encode_u32(&mut btn_payload, BTN_RIGHT);
    encode_u32(&mut btn_payload, 1); // PRESSED
    server.send_event(pointer_id, 3, &btn_payload).await;

    let click = tokio::time::timeout(Duration::from_secs(2), click_rx.recv())
        .await
        .expect("timed out waiting for desktop click")
        .expect("click channel closed");
    assert_eq!(click.button, BTN_RIGHT);
    assert_eq!(click.x, 640);
    assert_eq!(click.y, 480);
    assert_eq!(click.output_name.as_deref(), Some("DP-1"));
    assert_eq!(click.surface_width, 1920);
    assert_eq!(click.surface_height, 1080);

    // Hotplug add second output (global 20), then hotplug remove it
    let mut add_out = Vec::new();
    encode_u32(&mut add_out, 20);
    encode_string(&mut add_out, "wl_output");
    encode_u32(&mut add_out, 4);
    server.send_event(registry_id, 0, &add_out).await;

    let mut second_layer_surface_id = 0u32;
    while second_layer_surface_id == 0 {
        let msg = tokio::time::timeout(Duration::from_secs(2), server.next_msg())
            .await
            .expect("timed out waiting for hotplugged output catcher");
        if msg.obj_id == layer_shell_id && msg.opcode == 0 {
            let mut pos = 0;
            second_layer_surface_id = read_u32(&msg.payload, &mut pos);
        }
    }

    let mut rem_out = Vec::new();
    encode_u32(&mut rem_out, 20);
    server.send_event(registry_id, 1, &rem_out).await;

    let mut destroyed_second = false;
    while !destroyed_second {
        let msg = tokio::time::timeout(Duration::from_secs(2), server.next_msg())
            .await
            .expect("timed out waiting for hotplugged output teardown");
        if msg.obj_id == second_layer_surface_id && msg.opcode == 7 {
            destroyed_second = true;
        }
    }

    let _ = shutdown_tx.send(true);
    client_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn wayland_catcher_with_viewporter_and_hotplug() {
    run_wire_protocol_scenario(true).await;
}

#[tokio::test]
async fn wayland_catcher_without_viewporter_fallback_buffer() {
    run_wire_protocol_scenario(false).await;
}
