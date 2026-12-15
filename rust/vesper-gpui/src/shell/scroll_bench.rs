//! A real window, fixture messages, and pixel scroll events. No account or server.
use super::*;
use std::time::Instant;

impl Workspace {
    pub(crate) fn scroll_bench(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.reference(false, w, cx);
        let doc = &mut self.pages[0];
        let count = std::env::args()
            .nth(2)
            .map_or(200, |v| v.parse::<usize>().unwrap().clamp(40, 1000));
        doc.meta = (0..count).map(sample_message).collect();
        doc.items = doc
            .meta
            .iter()
            .map(|m| vesper_app_core::api::parse_chat_message(m).unwrap())
            .collect();
        doc.rebuild();
        self.route_fixture(count, w, cx);
        println!(
            "{count} entries, display refresh interval {:?}",
            w.refresh_interval(cx)
        );
        let view = cx.entity();
        sample(
            w,
            view,
            0,
            Instant::now(),
            Vec::new(),
            ListOffset::default(),
        );
    }
}
fn sample_message(i: usize) -> Value {
    let user = i.is_multiple_of(2);
    let text = if user {
        format!("Could you check section {i} of the notes?")
    } else {
        let mut text = format!(
            "**Section {i}**\n\nI reviewed the notes. Here are the main points to check during the next review.\n\n- Keep the draft open.\n- Verify the results with the team."
        );
        if i % 4 == 1 {
            text.push_str("\n\n~~~rust\nlet page = notes.current();\nprintln!(\"{page}\");\n~~~");
        }
        text
    };
    serde_json::json!({
        "id":format!("row-{i}"),
        "role":if user{"user"}else{"assistant"},
        "body_md":text,
        "created_at":"2026-11-28T18:00:00Z",
        "persona":{"name":"Judy","color":"#ff529c"}
    })
}
fn scroll(w: &mut Window, cx: &mut App, dy: f32) {
    w.dispatch_event(
        PlatformInput::Scroll(ScrollEvent {
            position: point(px(510.), px(315.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        }),
        cx,
    );
}
fn report(label: &str, mut samples: Vec<f64>) {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    println!(
        "{label}: n={n}, median={:.2}ms p95={:.2}ms mean={:.2}ms",
        samples[n / 2],
        samples[n * 95 / 100],
        samples.iter().sum::<f64>() / n as f64
    );
}
fn sample(
    w: &mut Window,
    view: Entity<Workspace>,
    frame: usize,
    last: Instant,
    mut intervals: Vec<f64>,
    previous: ListOffset,
) {
    w.on_next_frame(move |w, cx| {
        let now = Instant::now();
        let anchor = view.read(cx).bench_anchor();
        if frame > 12 {
            assert_ne!(anchor, previous, "No scroll progress on frame {frame}");
            intervals.push(now.duration_since(last).as_secs_f64() * 1000.);
        }
        if frame == 60 {
            let offset = if view.read(cx).pages[view.read(cx).nav.current()]
                .route
                .is_some()
            {
                -anchor.offset_in_item
            } else {
                view.read(cx).pages[0]
                    .scroll
                    .state
                    .scroll_px_offset_for_scrollbar()
                    .y
            };
            println!("midpoint {offset:?}");
            assert!(offset < px(-500.));
        }
        if frame == 132 {
            report("Frame callback interval", intervals);
            let mut draws = vec![];
            for _ in 0..24 {
                let start = Instant::now();
                scroll(w, cx, -23.);
                w.draw(cx).clear(cx);
                draws.push(start.elapsed().as_secs_f64() * 1000.);
            }
            report("Scroll dispatch and draw without presentation", draws);
            cx.quit();
            return;
        }
        if frame >= 4 {
            scroll(w, cx, if frame < 68 { -34. } else { 34. });
        }
        sample(w, view, frame + 1, now, intervals, anchor);
    });
}
