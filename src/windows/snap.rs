//! A geometry-only snapshot for the frozen selection overlay. No HWNDs survive
//! snapshot(), and moving the pointer never queries another process.

use super::window::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Window,
    Content,
    Control,
}

#[derive(Default)]
pub struct Windows {
    // Both roots and each set of siblings run from front to back.
    roots: Vec<Node>,
    monitors: Vec<Rect>,
    pub(crate) pointer: Option<(i32, i32)>,
}

struct Node {
    frame: Rect,
    client: Option<Rect>,
    below_caption: Option<Rect>,
    children: Vec<Node>,
}

impl Windows {
    /// Call once after enabling per-monitor DPI awareness, before showing our
    /// overlay. A window that disappeared mid-snapshot simply has no geometry.
    pub fn snapshot() -> Self {
        #[cfg(not(test))]
        {
            system::snapshot()
        }
        #[cfg(test)]
        {
            Self::default()
        }
    }

    pub(crate) fn monitor_at(&self, x: i32, y: i32) -> Option<Rect> {
        self.monitors.iter().copied().find(|r| contains(*r, x, y))
    }

    /// The last candidate is the visible root. Classify by geometry alone,
    /// so the overlay never requests a title or text from a foreign window.
    pub(crate) fn target(&self, root: Rect, selected: Rect) -> Target {
        if root == selected {
            return Target::Window;
        }
        if self
            .roots
            .iter()
            .find(|r| r.frame == root)
            .is_some_and(|r| r.client == Some(selected) || r.below_caption == Some(selected))
        {
            Target::Content
        } else {
            Target::Control
        }
    }

    /// Coordinates and results are physical screen pixels. As in Win32, the
    /// left/top edges are included and the right/bottom edges are excluded.
    pub fn candidates(&self, x: i32, y: i32) -> Vec<Rect> {
        if !self.monitors.is_empty() && self.monitor_at(x, y).is_none() {
            return Vec::new();
        }
        let hit = |r: Rect| contains(r, x, y);
        let Some(root) = self.roots.iter().find(|node| hit(node.frame)) else {
            return Vec::new();
        };

        // Descend only through the front sibling at each level. Sorting all
        // rectangles by area would also select smaller, obscured controls.
        let mut chain = Vec::new();
        let mut next = Some(root);
        while let Some(node) = next {
            if chain.last() != Some(&node.frame) {
                chain.push(node.frame);
            }
            let Some(client) = node.client.filter(|r| hit(*r)) else {
                break;
            };
            if client != node.frame {
                chain.push(client);
            }
            next = node.children.iter().find(|child| hit(child.frame));
        }
        // A custom title bar can share the client surface with real controls.
        // Include its measured lower edge only if it preserves containment.
        if let Some(body) = root.below_caption.filter(|r| hit(*r)) {
            let at = chain.partition_point(|r| encloses(*r, body));
            if at > 0 && chain[at - 1] != body && chain.get(at).is_none_or(|r| encloses(body, *r)) {
                chain.insert(at, body);
            }
        }
        chain.reverse();
        chain
    }
}

fn contains(r: Rect, x: i32, y: i32) -> bool {
    r.left <= x && x < r.right && r.top <= y && y < r.bottom
}

fn encloses(outer: Rect, inner: Rect) -> bool {
    outer.left <= inner.left
        && outer.top <= inner.top
        && outer.right >= inner.right
        && outer.bottom >= inner.bottom
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let r = Rect {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.left < r.right && r.top < r.bottom).then_some(r)
}

// Suppress zero-sized helper surfaces, separators, and tiny clipped slivers.
// Check the visible portion, not the original size of an offscreen control.
fn useful(r: &Rect) -> bool {
    let w = r.right.saturating_sub(r.left);
    let h = r.bottom.saturating_sub(r.top);
    w >= 8 && h >= 8 && w.saturating_mul(h) >= 144
}

impl Node {
    fn clipped(frame: Rect, client: Rect, parent: Rect) -> Option<Self> {
        let frame = intersect(frame, parent).filter(useful)?;
        Some(Self {
            frame,
            client: intersect(client, frame).filter(useful),
            below_caption: None,
            children: Vec::new(),
        })
    }
}

// DWM supplies a window-relative rectangle for the actual caption buttons.
// Accept only a credible row at the top. Custom browser tabs, sidebars and
// other panels without HWNDs have no known geometry and are never guessed.
fn below_caption(window: Rect, client: Rect, buttons: Rect) -> Option<Rect> {
    let buttons = Rect {
        left: window.left.checked_add(buttons.left)?,
        top: window.top.checked_add(buttons.top)?,
        right: window.left.checked_add(buttons.right)?,
        bottom: window.top.checked_add(buttons.bottom)?,
    };
    let visible = intersect(buttons, client).filter(useful)?;
    if visible.top - client.top > visible.height()
        || visible.bottom - client.top > client.height() / 3
    {
        return None;
    }
    let body = Rect {
        top: visible.bottom,
        ..client
    };
    useful(&body).then_some(body)
}

// Even hidden GPUI integration tests use a synthetic desktop. Do not compile
// the native enumeration or pointer queries into the test implementation.
#[cfg(not(test))]
mod system {
    use super::*;
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::mem::size_of;

    pub(super) fn snapshot() -> Windows {
        let Some(desktop) = desktop_bounds() else {
            return Windows::default();
        };
        let mut reader = Reader {
            ours: std::process::id(),
            shell: unsafe { GetShellWindow() },
            visited: HashSet::new(),
        };
        let mut roots: Vec<Node> = Vec::new();
        for hwnd in top_level_windows() {
            if hwnd == reader.shell {
                continue;
            }
            let Some(mut node) = reader.read(hwnd, desktop, true) else {
                continue;
            };
            // A covered root can never be the frontmost window at the pointer.
            if roots.iter().any(|front| encloses(front.frame, node.frame)) {
                continue;
            }
            reader.children(hwnd, &mut node, 0);
            roots.push(node);
        }
        let mut position = Cursor::default();
        let pointer =
            (unsafe { GetCursorPos(&mut position) } != 0).then_some((position.x, position.y));
        Windows {
            roots,
            pointer,
            monitors: monitors(),
        }
    }

    fn monitors() -> Vec<Rect> {
        unsafe extern "system" fn visit(_: isize, _: isize, rect: *mut Rect, data: isize) -> i32 {
            // Windows retains ownership of rect. Copy it during the synchronous call.
            let screens = unsafe { &mut *(data as *mut Vec<Rect>) };
            if rect.is_null() || screens.try_reserve(1).is_err() {
                return 0;
            }
            screens.push(unsafe { *rect });
            1
        }
        let mut screens = Vec::new();
        unsafe {
            EnumDisplayMonitors(
                0,
                std::ptr::null(),
                visit,
                (&mut screens as *mut Vec<Rect>) as isize,
            )
        };
        screens
    }

    #[repr(C)]
    #[derive(Default)]
    struct Cursor {
        x: i32,
        y: i32,
    }

    struct Reader {
        ours: u32,
        shell: isize,
        visited: HashSet<isize>,
    }

    impl Reader {
        fn read(&self, hwnd: isize, parent: Rect, root: bool) -> Option<Node> {
            let mut info = WindowInfo {
                size: size_of::<WindowInfo>() as u32,
                ..Default::default()
            };
            // GetWindowInfo returns both rectangles in screen coordinates. No
            // WM_NCHITTEST, title/class lookup, accessibility calls or activation.
            if unsafe { GetWindowInfo(hwnd, &mut info) } == 0
                || info.style & (WS_VISIBLE | WS_MINIMIZE) != WS_VISIBLE
                || info.ex_style & WS_EX_TRANSPARENT != 0
                || (info.style & WS_CHILD == 0) != root
            {
                return None;
            }
            let pid = process_id(hwnd)?;
            if pid == self.ours {
                return None;
            }
            if info.ex_style & WS_EX_LAYERED != 0 && fully_transparent(hwnd) {
                return None;
            }
            if root
                && info.style & WS_CAPTION == 0
                && encloses(info.window, parent)
                && self.shell != 0
                && process_id(self.shell) == Some(pid)
            {
                // Explorer may put additional desktop-sized wallpaper hosts
                // alongside its shell window. Keep taskbars and folder windows.
                return None;
            }
            let frame = if root {
                dwm_rect(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS).unwrap_or(info.window)
            } else {
                info.window
            };
            let mut node = Node::clipped(frame, info.client, parent)?;
            if cloaked(hwnd) {
                return None;
            }
            if root {
                if let Some(client) = node.client.filter(|c| c.top == node.frame.top) {
                    node.below_caption = dwm_rect(hwnd, DWMWA_CAPTION_BUTTON_BOUNDS)
                        .and_then(|buttons| below_caption(info.window, client, buttons));
                }
            }
            Some(node)
        }

        fn children(&mut self, parent: isize, node: &mut Node, depth: usize) {
            let Some(client) = node.client else { return };
            // A moving/reparented HWND can otherwise make a GetWindow traversal
            // cycle. The limits bound work on unusually deep or very busy desktops.
            const MAX_DEPTH: usize = 32;
            const MAX_CHILDREN: usize = 8192;
            if depth >= MAX_DEPTH || self.visited.len() >= MAX_CHILDREN {
                return;
            }
            let mut hwnd = unsafe { GetTopWindow(parent) };
            while hwnd != 0 && self.visited.len() < MAX_CHILDREN && self.visited.insert(hwnd) {
                let current = hwnd;
                hwnd = unsafe { GetWindow(current, GW_HWNDNEXT) };
                if unsafe { GetAncestor(current, GA_PARENT) } != parent {
                    break;
                }
                if let Some(mut child) = self.read(current, client, false) {
                    self.children(current, &mut child, depth + 1);
                    node.children.push(child);
                }
            }
        }
    }

    fn desktop_bounds() -> Option<Rect> {
        let left = unsafe { GetSystemMetrics(76) }; // SM_XVIRTUALSCREEN
        let top = unsafe { GetSystemMetrics(77) }; // SM_YVIRTUALSCREEN
        let width = unsafe { GetSystemMetrics(78) }; // SM_CXVIRTUALSCREEN
        let height = unsafe { GetSystemMetrics(79) }; // SM_CYVIRTUALSCREEN
        if width <= 0 || height <= 0 {
            return None;
        }
        Some(Rect {
            left,
            top,
            right: left.checked_add(width)?,
            bottom: top.checked_add(height)?,
        })
    }

    fn top_level_windows() -> Vec<isize> {
        unsafe extern "system" fn visit(hwnd: isize, data: isize) -> i32 {
            // EnumWindows calls synchronously, with this local Vec as its argument.
            let handles = unsafe { &mut *(data as *mut Vec<isize>) };
            if handles.try_reserve(1).is_err() {
                return 0;
            }
            handles.push(hwnd);
            1
        }
        let mut handles = Vec::new();
        unsafe { EnumWindows(visit, (&mut handles as *mut Vec<isize>) as isize) };
        handles
    }

    fn process_id(hwnd: isize) -> Option<u32> {
        let mut id = 0;
        let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut id) };
        (thread != 0 && id != 0).then_some(id)
    }

    fn fully_transparent(hwnd: isize) -> bool {
        let mut alpha = 255;
        let mut flags = 0;
        let ok = unsafe {
            GetLayeredWindowAttributes(hwnd, std::ptr::null_mut(), &mut alpha, &mut flags)
        };
        ok != 0 && flags & LWA_ALPHA != 0 && alpha == 0
    }

    fn cloaked(hwnd: isize) -> bool {
        let mut value = 0u32;
        let result = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&mut value as *mut u32).cast(),
                size_of::<u32>() as u32,
            )
        };
        result >= 0 && value != 0
    }

    fn dwm_rect(hwnd: isize, attr: u32) -> Option<Rect> {
        let mut rect = Rect::default();
        let result = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                attr,
                (&mut rect as *mut Rect).cast(),
                size_of::<Rect>() as u32,
            )
        };
        (result >= 0 && rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
    }

    const WS_VISIBLE: u32 = 0x1000_0000;
    const WS_MINIMIZE: u32 = 0x2000_0000;
    const WS_CHILD: u32 = 0x4000_0000;
    const WS_CAPTION: u32 = 0x00c0_0000;
    const WS_EX_TRANSPARENT: u32 = 0x20;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const LWA_ALPHA: u32 = 2;
    const GA_PARENT: u32 = 1;
    const GW_HWNDNEXT: u32 = 2;
    const DWMWA_CAPTION_BUTTON_BOUNDS: u32 = 5;
    const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
    const DWMWA_CLOAKED: u32 = 14;

    #[repr(C)]
    #[derive(Default)]
    struct WindowInfo {
        size: u32,
        window: Rect,
        client: Rect,
        style: u32,
        ex_style: u32,
        status: u32,
        border_x: u32,
        border_y: u32,
        window_type: u16,
        creator_version: u16,
    }

    const _: () = assert!(size_of::<WindowInfo>() == 60);

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetCursorPos(point: *mut Cursor) -> i32;
        fn EnumDisplayMonitors(
            dc: isize,
            clip: *const Rect,
            visit: unsafe extern "system" fn(isize, isize, *mut Rect, isize) -> i32,
            data: isize,
        ) -> i32;
        fn EnumWindows(visit: unsafe extern "system" fn(isize, isize) -> i32, data: isize) -> i32;
        fn GetTopWindow(hwnd: isize) -> isize;
        fn GetWindow(hwnd: isize, command: u32) -> isize;
        fn GetAncestor(hwnd: isize, flag: u32) -> isize;
        fn GetShellWindow() -> isize;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn GetWindowInfo(hwnd: isize, info: *mut WindowInfo) -> i32;
        fn GetSystemMetrics(index: i32) -> i32;
        fn GetLayeredWindowAttributes(
            hwnd: isize,
            key: *mut u32,
            alpha: *mut u8,
            flags: *mut u32,
        ) -> i32;
    }

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmGetWindowAttribute(hwnd: isize, attr: u32, value: *mut c_void, size: u32) -> i32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    fn surface(frame: Rect) -> Node {
        Node::clipped(frame, frame, frame).unwrap()
    }

    #[test]
    fn under_pointer_walks_from_control_to_outer_frame() {
        let frame = rect(-800, -50, 0, 550);
        let client = rect(-790, -10, -10, 540);
        let pane = rect(-700, 20, -40, 510);
        let inner = rect(-697, 23, -43, 507);
        let button = rect(-600, 400, -500, 450);
        let mut root = Node::clipped(frame, client, frame).unwrap();
        let mut panel = Node::clipped(pane, inner, client).unwrap();
        panel.children.push(surface(button));
        root.children.push(panel);
        let desktop = Windows {
            roots: vec![root],
            ..Windows::default()
        };
        assert_eq!(
            desktop.candidates(-600, 400),
            [button, inner, pane, client, frame]
        );
        assert_eq!(desktop.candidates(-500, 400), [inner, pane, client, frame]);
        assert_eq!(desktop.candidates(-700, 20), [pane, client, frame]);
        assert_eq!(desktop.candidates(-740, 20), [client, frame]);
        assert_eq!(desktop.candidates(-400, -35), [frame]);
        assert_eq!(desktop.target(frame, frame), Target::Window);
        assert_eq!(desktop.target(frame, client), Target::Content);
        assert_eq!(desktop.target(frame, pane), Target::Control);
        assert_eq!(desktop.target(frame, button), Target::Control);
        assert!(desktop.candidates(0, -35).is_empty());
        assert!(desktop.candidates(-20, 550).is_empty());
    }

    #[test]
    fn front_window_and_front_sibling_win_even_when_larger() {
        let front = rect(0, 0, 400, 400);
        let rear = rect(100, 100, 500, 250);
        let upper = rect(50, 50, 250, 300);
        let lower = rect(150, 150, 350, 200);
        let mut root = surface(front);
        root.children = vec![surface(upper), surface(lower)];
        let desktop = Windows {
            roots: vec![root, surface(rear)],
            ..Windows::default()
        };
        assert_eq!(desktop.candidates(180, 175), [upper, front]);
        assert_eq!(desktop.candidates(250, 175), [lower, front]);
        assert_eq!(desktop.candidates(399, 175), [front]);
        assert_eq!(desktop.candidates(400, 175), [rear]);
    }

    #[test]
    fn adjacent_windows_share_no_pixels_and_leave_no_gap() {
        let left = rect(-300, -20, 0, 80);
        let right = rect(0, -20, 300, 80);
        let desktop = Windows {
            roots: vec![surface(left), surface(right)],
            monitors: vec![left, right],
            ..Windows::default()
        };
        for x in -300..300 {
            assert_eq!(
                desktop.candidates(x, -20),
                [if x < 0 { left } else { right }]
            );
            assert_eq!(
                desktop.monitor_at(x, -20),
                Some(if x < 0 { left } else { right })
            );
        }
        assert!(desktop.candidates(-301, 0).is_empty());
        assert!(desktop.candidates(300, 0).is_empty());
        assert!(Windows::default().candidates(0, 0).is_empty());
    }

    #[test]
    fn a_gap_between_offset_monitors_is_not_a_visible_surface() {
        let frame = rect(-300, -100, 300, 150);
        let desktop = Windows {
            roots: vec![surface(frame)],
            monitors: vec![rect(-300, -100, 0, 100), rect(0, 0, 300, 150)],
            ..Windows::default()
        };
        assert_eq!(desktop.candidates(-1, -1), [frame]);
        assert!(desktop.candidates(0, -1).is_empty());
        assert_eq!(desktop.candidates(0, 0), [frame]);
    }

    #[test]
    fn clips_to_each_client_and_skips_empty_or_tiny_slivers() {
        let screen = rect(-1024, -768, 1920, 1080);
        let frame = rect(-1200, -780, 500, 600);
        let client = rect(-1190, -740, 490, 590);
        let root = Node::clipped(frame, client, screen).unwrap();
        assert_eq!(root.frame, rect(-1024, -768, 500, 600));
        let clip = root.client.unwrap();
        assert_eq!(clip, rect(-1024, -740, 490, 590));
        let panel = rect(-1100, -750, -990, -700);
        let child = Node::clipped(panel, panel, clip).unwrap();
        assert_eq!(child.frame, rect(-1024, -740, -990, -700));
        assert_eq!(child.client, Some(child.frame));
        assert!(Node::clipped(rect(487, 10, 550, 210), client, clip).is_none());
        assert!(Node::clipped(rect(490, 10, 510, 30), client, clip).is_none());
        assert!(Node::clipped(rect(12, 12, 10, 10), client, clip).is_none());
        assert!(Node::clipped(rect(0, 0, 1, 1), client, clip).is_none());
    }

    #[test]
    fn borderless_surface_uses_measured_caption_and_removes_duplicate_wrappers() {
        let raw = rect(-2000, -500, -900, 100);
        let visible = rect(-1992, -492, -908, 92);
        let buttons = rect(920, 8, 1092, 48);
        let body = rect(-1992, -452, -908, 92);
        let panel = rect(-1700, -400, -1000, 80);
        let mut root = Node::clipped(visible, raw, visible).unwrap();
        root.below_caption = below_caption(raw, visible, buttons);
        assert_eq!(root.below_caption, Some(body));
        let mut wrapper = surface(visible);
        wrapper.children.push(surface(panel));
        root.children.push(wrapper);
        let desktop = Windows {
            roots: vec![root],
            ..Windows::default()
        };
        assert_eq!(desktop.candidates(-1670, -400), [panel, body, visible]);
        assert_eq!(desktop.candidates(-1800, -452), [body, visible]);
        assert_eq!(desktop.candidates(-1800, -453), [visible]);
        assert!(below_caption(raw, visible, Rect::default()).is_none());
        assert!(below_caption(raw, visible, rect(920, 300, 1092, 340)).is_none());
        assert!(below_caption(raw, visible, rect(920, 8, 1092, 498)).is_none());
    }

    #[test]
    fn real_control_crossing_the_caption_edge_takes_priority() {
        let frame = rect(0, 0, 600, 480);
        let panel = rect(100, 5, 550, 410);
        let mut root = surface(frame);
        root.below_caption = Some(rect(0, 32, 600, 480));
        root.children.push(surface(panel));
        let desktop = Windows {
            roots: vec![root],
            ..Windows::default()
        };
        assert_eq!(desktop.candidates(150, 100), [panel, frame]);
    }
}
