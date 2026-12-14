//! 在显示主窗口前一次性恢复外框。统一使用 AppKit 的全局逻辑点（左下角原点），
//! 不把一个屏幕的物理坐标拿到另一个缩放比例下换算。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    fn overlap(self, other: Self) -> f64 {
        let dx = (self.x + self.w).min(other.x + other.w) - self.x.max(other.x);
        let dy = (self.y + self.h).min(other.y + other.h) - self.y.max(other.y);
        dx.max(0.0) * dy.max(0.0)
    }
}

/// 已保存的是左上角相对主屏左上角的偏移；外框尺寸包含本次系统实际使用的标题栏。
/// 选与原窗口重叠最大的工作区；屏幕已拔掉或首次打开时，缩到主屏能放下再居中。
fn fit(position: Option<(f64, f64)>, outer: (f64, f64), primary_top: f64, areas: &[Rect]) -> Option<Rect> {
    let (w, h) = outer;
    let origin = position.filter(|(x, y)| x.is_finite() && y.is_finite()).map(|(x, y)| (x, primary_top - y));
    let mut area = None;
    let mut best = 0.0;
    for &screen in areas {
        if !(screen.w > 0.0 && screen.h > 0.0) {
            continue;
        }
        area.get_or_insert(screen);
        if let Some((x, top)) = origin {
            let overlap = screen.overlap(Rect { x, y: top - h, w, h });
            if overlap > best {
                best = overlap;
                area = Some(screen);
            }
        }
    }
    let a = area?;
    let (w, h) = (w.min(a.w), h.min(a.h));
    let (x, y) = match origin {
        Some((x, top)) if best > 0.0 => (x.clamp(a.x, a.x + (a.w - w)), (top - h).clamp(a.y, a.y + (a.h - h))),
        _ => (a.x + ((a.w - w) / 2.0).floor(), a.y + ((a.h - h) / 2.0).floor()),
    };
    Some(Rect { x, y, w, h })
}

#[cfg(target_os = "macos")]
pub(super) fn restore(window: &objc2_app_kit::NSWindow, position: Option<(f64, f64)>, width: f64, height: f64) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    let Some(mtm) = MainThreadMarker::new() else { return };
    let screens = NSScreen::screens(mtm);
    let Some(primary) = screens.firstObject() else { return };
    let frame = primary.frame();
    let areas: Vec<_> = (0..screens.count())
        .map(|i| {
            let r = screens.objectAtIndex(i).visibleFrame();
            Rect { x: r.origin.x, y: r.origin.y, w: r.size.width, h: r.size.height }
        })
        .collect();
    let outer = window.frameRectForContentRect(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height))).size;
    let Some(r) = fit(position, (outer.width, outer.height), frame.origin.y + frame.size.height, &areas) else { return };
    let target = NSRect::new(NSPoint::new(r.x, r.y), NSSize::new(r.w, r.h));
    // 窗口最小尺寸只在异常小的工作区里放宽，不能让系统把它撑出屏幕。
    let min = window.minSize();
    if r.w < min.width || r.h < min.height {
        window.setMinSize(NSSize::new(min.width.min(r.w), min.height.min(r.h)));
    }
    window.setFrame_display(target, false);
}

#[cfg(test)]
mod tests {
    use super::*;
    const MAIN: Rect = Rect { x: 0.0, y: 70.0, w: 1440.0, h: 805.0 };

    #[test]
    fn relaunch_keeps_outer_top_left_without_titlebar_drift() {
        let mut pos = (100.0, 65.0);
        for _ in 0..10 {
            let r = fit(Some(pos), (1024.0, 720.0 + 28.0), 900.0, &[MAIN]).unwrap();
            pos = (r.x, 900.0 - (r.y + r.h));
            assert_eq!(pos, (100.0, 65.0));
        }
    }

    #[test]
    fn visible_titlebar_is_not_enough() {
        let r = fit(Some((1300.0, 120.0)), (900.0, 720.0), 900.0, &[MAIN]).unwrap();
        assert_eq!(r, Rect { x: 540.0, y: 70.0, w: 900.0, h: 720.0 });
    }

    #[test]
    fn default_and_oversize_fit_menu_bar_and_dock() {
        let r = fit(None, (1280.0, 848.0), 900.0, &[MAIN]).unwrap();
        assert_eq!(r, Rect { x: 80.0, y: 70.0, w: 1280.0, h: 805.0 });
        assert_eq!(fit(Some((-20.0, -10.0)), (2560.0, 1500.0), 900.0, &[MAIN]), Some(MAIN));
    }

    #[test]
    fn tiny_work_area_and_side_dock() {
        let small = Rect { x: 65.0, y: 0.0, w: 355.0, h: 420.0 };
        assert_eq!(fit(None, (420.0, 508.0), 450.0, &[small]), Some(small));
    }

    #[test]
    fn negative_coordinates_and_disconnected_display() {
        let left = Rect { x: -1920.0, y: -200.0, w: 1870.0, h: 1060.0 };
        let pos = Some((-1300.0, 90.0));
        let size = (1000.0, 600.0);
        assert_eq!(fit(pos, size, 900.0, &[MAIN, left]).unwrap().x, -1300.0);
        assert_eq!(fit(pos, size, 900.0, &[MAIN]).unwrap(), Rect { x: 220.0, y: 172.0, w: 1000.0, h: 600.0 });
    }

    #[test]
    fn spanning_displays_prefers_most_visible_screen() {
        let above = Rect { x: 0.0, y: 900.0, ..MAIN };
        let r = fit(Some((60.0, -520.0)), (800.0, 650.0), 900.0, &[MAIN, above]).unwrap();
        assert_eq!(r.y, 900.0);
        assert!(fit(None, (800.0, 650.0), 900.0, &[]).is_none());
    }
}
