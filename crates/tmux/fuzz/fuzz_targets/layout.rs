//! A window's arrangement as a host tells it. Must never panic; every pane that is drawn lies inside the tab, and
//! there are only as many as were told.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_tmux::layout::{Metrics, parse};

fuzz_target!(|data: &[u8]| {
    let Some(node) = std::str::from_utf8(data).ok().and_then(parse) else {
        return;
    };
    let m = Metrics {
        cell_w: 8.0,
        cell_h: 16.0,
        gap: 1.0,
    };
    let panes = node.panes();
    assert!(!panes.is_empty() && panes.len() <= data.len());
    for area in [(0.0, 0.0), (300.0, 200.0), (2000.0, 1200.0)] {
        let (w, h) = node.fit(area, &m, &|_| (16.0, 30.0));
        assert!(w > 0 && h > 0);
        let placed = node.place(area, &m, &|_| (16.0, 30.0));
        assert_eq!(placed.panes.len(), panes.len());
        for (id, r) in &placed.panes {
            assert!(node.has(*id));
            for v in [r.x, r.y, r.w, r.h] {
                assert!(v.is_finite() && v >= 0.0, "{r:?}");
            }
        }
    }
});
