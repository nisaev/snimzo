use super::super::GetWindowLongPtrW;
use super::*;

#[link(name = "user32")]
unsafe extern "system" {
    fn SendMessageW(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize;
}

fn packed(x: i32, y: i32) -> isize {
    ((x as u16 as u32) | ((y as u16 as u32) << 16)) as isize
}

fn edges(rect: Rect) -> [(i32, i32, isize); 8] {
    let (left, top, right, bottom) = (rect.left, rect.top, rect.right - 1, rect.bottom - 1);
    let x = left + rect.width() / 2;
    let y = top + rect.height() / 2;
    [
        (left, top, HTTOPLEFT),
        (x, top, HTTOP),
        (right, top, HTTOPRIGHT),
        (right, y, HTRIGHT),
        (right, bottom, HTBOTTOMRIGHT),
        (x, bottom, HTBOTTOM),
        (left, bottom, HTBOTTOMLEFT),
        (left, y, HTLEFT),
    ]
}

/// Called only by the optional hidden-window layout check, after w.draw()
/// and outside GPUI updates. Send no input and never manipulate a real window.
pub fn check_chrome(hwnd: isize) -> Result<(), String> {
    if !ours(hwnd) || unsafe { GetWindowLongPtrW(hwnd, -16) } & 0x1000_0000 != 0 {
        return Err("Expected our own hidden layout-test window".into());
    }
    let f = frame(hwnd).ok_or("Missing window subclass")?;
    let client = client_rect(hwnd).ok_or("Missing client rectangle")?;
    let area = f.drag;
    if !(area.width > 0. && area.height > 0.) {
        return Err(format!("Missing draggable header at {client:?}"));
    }
    let scale = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.;
    let x = client.left + ((area.x + area.width / 2.) * scale).round() as i32;
    let y = client.top + ((area.y + area.height / 2.) * scale).round() as i32;
    let query = |x, y| unsafe { SendMessageW(hwnd, WM_NCHITTEST, 0, packed(x, y)) };
    if query(x, y) != HTCAPTION {
        return Err(format!("Header at {x},{y} is not draggable in {client:?}"));
    }
    // Close / Stop is the rightmost button in all three modes.
    let button = client.right - (26. * scale).round() as i32;
    if query(button, y) != HTCLIENT {
        return Err(format!(
            "Title button blocked at {button},{y} in {client:?}"
        ));
    }
    for (x, y, expected) in edges(client) {
        let actual = query(x, y);
        if f.kind == Kind::Compact {
            if !matches!(actual, HTCLIENT | HTCAPTION) {
                return Err(format!("Unexpected toolbar resize hit {actual} at {x},{y}"));
            }
        } else if actual != expected {
            return Err(format!(
                "Hit {actual} instead of {expected} at {x},{y} in {client:?}"
            ));
        }
    }
    Ok(())
}

fn example(kind: Kind) -> Frame {
    Frame {
        kind,
        drag: Area {
            x: 80.,
            y: 0.,
            width: 240.,
            height: 40.,
        },
    }
}

#[test]
fn eight_resize_targets_survive_frame_insets_and_negative_screen_coordinates() {
    for dpi in [96, 120, 144, 168, 192, 240] {
        let scale = |n: u32| (n * dpi / 96) as i32;
        let client = Rect {
            left: -1980,
            top: -340,
            right: -1980 + scale(440),
            bottom: -340 + scale(400),
        };
        for kind in [Kind::Panel, Kind::Editor] {
            let f = example(kind);
            let outer = if kind == Kind::Panel {
                client
            } else {
                Rect {
                    left: client.left - scale(8),
                    right: client.right + scale(8),
                    top: client.top - 1,
                    bottom: client.bottom + scale(8),
                }
            };
            for (x, y, expected) in edges(client).into_iter().chain(edges(outer)) {
                let p = screen_point(packed(x, y));
                assert_eq!((p.x, p.y), (x, y));
                assert_eq!(hit(f, p, outer, client, dpi, false), expected);
                assert!(cursor_resource(expected).is_some());
                assert!(!matches!(
                    hit(f, p, outer, client, dpi, true),
                    HTLEFT..=HTBOTTOMRIGHT
                ));
            }
            let point = |x, y| Point {
                x: client.left + scale(x),
                y: client.top + scale(y),
            };
            let at = |x, y| hit(f, point(x, y), outer, client, dpi, false);
            assert_eq!(at(10, 2), HTTOPLEFT);
            assert_eq!(at(2, 10), HTTOPLEFT);
            assert_eq!(at(10, 10), HTCLIENT);
            assert_eq!(at(80, 20), HTCAPTION);
            assert_eq!(at(320, 20), HTCLIENT);
            assert_eq!(at(421, 5), HTCLIENT);
            if kind == Kind::Editor {
                assert_eq!(at(421, 4), HTCLIENT);
            }
            assert_eq!(at(210, 40), HTCLIENT);
            assert_eq!(at(210, 2), HTTOP);
            assert_eq!(at(210, 6), HTCAPTION);
            assert_eq!(at(530, 20), HTNOWHERE);
        }
    }
}

#[test]
fn only_the_toolbar_can_move_and_neither_resizes() {
    let rect = Rect {
        left: 0,
        top: 0,
        right: 410,
        bottom: 54,
    };
    for kind in [Kind::Overlay, Kind::Compact] {
        let at = |x, y| hit(example(kind), Point { x, y }, rect, rect, 96, false);
        for (x, y, _) in edges(rect) {
            assert!(matches!(at(x, y), HTCLIENT | HTCAPTION));
        }
        assert_eq!(
            at(200, 15),
            if kind == Kind::Overlay {
                HTCLIENT
            } else {
                HTCAPTION
            }
        );
        assert_eq!(at(380, 15), HTCLIENT);
    }
}

#[test]
fn minimum_tracks_dpi_and_never_exceeds_work_area() {
    let work = Rect {
        left: -1000,
        top: -50,
        right: 0,
        bottom: 690,
    };
    let border = Point { x: 24, y: 14 };
    let editor = minimum(Kind::Editor, 144, border, work);
    assert_eq!((editor.x, editor.y), (588, 464));
    let panel = minimum(Kind::Panel, 120, Point::default(), work);
    assert_eq!((panel.x, panel.y), (513, 413));
    let capped = minimum(Kind::Panel, 240, Point::default(), work);
    assert_eq!((capped.x, capped.y), (1000, 740));
}
