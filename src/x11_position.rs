use anyhow::{Context, Result, anyhow};
use std::thread;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConfigureWindowAux, ConnectionExt, MapState, Window,
};
use x11rb::rust_connection::RustConnection;

const FIND_TIMEOUT: Duration = Duration::from_secs(5);
const FIND_INTERVAL: Duration = Duration::from_millis(30);
const SETTLE_DELAY: Duration = Duration::from_millis(80);
const MOVE_INTERVAL: Duration = Duration::from_millis(50);
const MOVE_ATTEMPTS: usize = 12;
const TREE_DEPTH: usize = 4;

/// GPUI's Blade backend uses queue family zero and accepts a PCI device ID.
/// Only probe after the default adapter failed to open an X11 window.
pub fn presentation_device() -> Option<u32> {
    use ash::{Entry, khr, vk};
    let (connection, screen) = x11rb::xcb_ffi::XCBConnection::connect(None).ok()?;
    let visual = connection.setup().roots.get(screen)?.root_visual;
    let extensions = [khr::surface::NAME.as_ptr(), khr::xcb_surface::NAME.as_ptr()];
    let info = vk::InstanceCreateInfo::default().enabled_extension_names(&extensions);
    // SAFETY: the loader, instance and private XCB connection outlive all
    // queries. No device or surface is created. Only the numeric ID escapes.
    unsafe {
        let entry = Entry::load().ok()?;
        let instance = entry.create_instance(&info, None).ok()?;
        let xcb = khr::xcb_surface::Instance::new(&entry, &instance);
        let device = instance
            .enumerate_physical_devices()
            .ok()
            .and_then(|devices| {
                devices.into_iter().find_map(|gpu| {
                    let id = instance.get_physical_device_properties(gpu).device_id;
                    let supported = (xcb.fp().get_physical_device_xcb_presentation_support_khr)(
                        gpu,
                        0,
                        connection.get_raw_xcb_connection().cast(),
                        visual,
                    );
                    (id != 0 && supported == vk::TRUE).then_some(id)
                })
            });
        instance.destroy_instance(None);
        device
    }
}

pub fn reposition_after_map(pid: u32, x: i32, y: i32) {
    thread::spawn(move || {
        if let Err(error) = reposition(pid, x, y) {
            eprintln!("basalt-forge: could not restore window position: {error:#}");
        }
    });
}

fn reposition(pid: u32, x: i32, y: i32) -> Result<()> {
    let (connection, screen_number) =
        RustConnection::connect(None).context("connect to the X11 display")?;
    let root = connection.setup().roots[screen_number].root;
    let window = wait_for_window(&connection, root, pid)?;
    wait_until_viewable(&connection, window)?;
    // GNOME applies its own placement while mapping the window. Move after that.
    thread::sleep(SETTLE_DELAY);
    let (frame_left, frame_top) = frame_extents(&connection, window)?;
    let request_x = x - frame_left;
    let request_y = y - frame_top;
    for _ in 0..MOVE_ATTEMPTS {
        if client_origin(&connection, window, root)? == (x, y) {
            return Ok(());
        }
        connection
            .configure_window(window, &ConfigureWindowAux::new().x(request_x).y(request_y))?
            .check()?;
        connection.flush()?;
        thread::sleep(MOVE_INTERVAL);
    }
    let (actual_x, actual_y) = client_origin(&connection, window, root)?;
    if (actual_x, actual_y) == (x, y) {
        Ok(())
    } else {
        Err(anyhow!(
            "the window stayed at ({actual_x}, {actual_y}) instead of ({x}, {y})"
        ))
    }
}

fn wait_for_window(connection: &RustConnection, root: Window, pid: u32) -> Result<Window> {
    let deadline = Instant::now() + FIND_TIMEOUT;
    loop {
        if let Some(window) = find_managed_window(connection, root, pid)? {
            return Ok(window);
        }
        if Instant::now() >= deadline {
            return Err(anyhow!("could not find the Basalt Forge window"));
        }
        thread::sleep(FIND_INTERVAL);
    }
}

fn find_managed_window(
    connection: &RustConnection,
    root: Window,
    pid: u32,
) -> Result<Option<Window>> {
    let client_list = intern_atom(connection, b"_NET_CLIENT_LIST")?;
    let pid_atom = intern_atom(connection, b"_NET_WM_PID")?;
    let reply = connection
        .get_property(false, root, client_list, AtomEnum::WINDOW, 0, 1024)?
        .reply()?;
    if let Some(windows) = reply.value32() {
        for window in windows {
            if window_pid(connection, window, pid_atom)? == Some(pid) {
                return Ok(Some(window));
            }
        }
    }
    find_window_in_tree(connection, root, pid_atom, pid, 0, TREE_DEPTH)
}

fn find_window_in_tree(
    connection: &RustConnection,
    current: Window,
    pid_atom: Atom,
    pid: u32,
    depth: usize,
    max_depth: usize,
) -> Result<Option<Window>> {
    if depth > 0 && window_pid(connection, current, pid_atom)? == Some(pid) {
        return Ok(Some(current));
    }
    if depth >= max_depth {
        return Ok(None);
    }
    let tree = connection.query_tree(current)?.reply()?;
    for child in tree.children {
        if let Some(found) =
            find_window_in_tree(connection, child, pid_atom, pid, depth + 1, max_depth)?
        {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

fn wait_until_viewable(connection: &RustConnection, window: Window) -> Result<()> {
    let deadline = Instant::now() + FIND_TIMEOUT;
    loop {
        let attributes = connection.get_window_attributes(window)?.reply()?;
        if attributes.map_state == MapState::VIEWABLE {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(anyhow!("the Basalt Forge window did not become visible"));
        }
        thread::sleep(FIND_INTERVAL);
    }
}

fn window_pid(connection: &RustConnection, window: Window, pid_atom: Atom) -> Result<Option<u32>> {
    let reply = connection
        .get_property(false, window, pid_atom, AtomEnum::CARDINAL, 0, 1)?
        .reply()?;
    Ok(reply.value32().and_then(|mut values| values.next()))
}

fn frame_extents(connection: &RustConnection, window: Window) -> Result<(i32, i32)> {
    let atom = intern_atom(connection, b"_NET_FRAME_EXTENTS")?;
    let reply = connection
        .get_property(false, window, atom, AtomEnum::CARDINAL, 0, 4)?
        .reply()?;
    let mut values = reply.value32().into_iter().flatten();
    let left = values.next().unwrap_or(0) as i32;
    let _right = values.next().unwrap_or(0);
    let top = values.next().unwrap_or(0) as i32;
    Ok((left, top))
}

fn client_origin(connection: &RustConnection, window: Window, root: Window) -> Result<(i32, i32)> {
    let reply = connection
        .translate_coordinates(window, root, 0, 0)?
        .reply()?;
    Ok((i32::from(reply.dst_x), i32::from(reply.dst_y)))
}

fn intern_atom(connection: &RustConnection, name: &[u8]) -> Result<Atom> {
    Ok(connection.intern_atom(false, name)?.reply()?.atom)
}
