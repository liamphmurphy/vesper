use super::*;

pub(super) struct Playback {
    transition: String,
    duration: u64,
    start: String,
    current: String,
    trail: Vec<String>,
    hints: bool,
    token: Rc<()>,
    name: String,
    image: Arc<RenderImage>,
    bounds: ds::DsBox,
    hotspots: Vec<(ds::DsBox, String, String)>,
}
impl Workspace {
    pub(super) fn prototype_go(&mut self, target: &str, cx: &mut Cx) {
        let Some(d) = self
            .hub
            .tools
            .pages
            .document
            .as_mut()
            .filter(|d| d.presenting && d.kind == Designs)
        else {
            return;
        };
        let prev = d.canvas.playback.as_ref();
        let Some(first) = ds::ds_prototype_start_screen(
            d.json.to_string(),
            None,
            Some(string(&d.json["pages"][d.index], "id")),
        ) else {
            return;
        };
        let start = prev.map(|v| v.start.clone()).unwrap_or(first.id);
        let mut trail = prev.map(|v| v.trail.clone()).unwrap_or_default();
        let current = match target {
            "restart" => {
                trail.clear();
                start.clone()
            }
            "back" => trail.pop().unwrap_or_else(|| start.clone()),
            id => {
                if let Some(prev) = prev {
                    if prev.current == id {
                        return;
                    }
                    trail.push(prev.current.clone());
                    if trail.len() > 100 {
                        trail.remove(0);
                    }
                }
                id.to_string()
            }
        };
        let Some(screen) = ds::ds_prototype_screens(d.json.to_string())
            .into_iter()
            .find(|x| x.id == current)
        else {
            return;
        };
        let mut solo = d.json.clone();
        let Some(index) = array(&solo, "pages")
            .iter()
            .position(|p| p["id"] == screen.page_id)
        else {
            return;
        };
        let page = &mut solo["pages"][index];
        let Some(frame) = array(page, "children")
            .iter()
            .find(|v| v["id"] == current)
            .cloned()
        else {
            return;
        };
        page["children"] = json!([frame]);
        page["connectors"] = json!([]);
        let Ok(layout) = ds::ds_layout_page(solo.to_string(), solo["pages"][index].to_string())
        else {
            return;
        };
        let Some(image) = artwork::preview(Designs, &solo, index, &d.images) else {
            return;
        };
        let links: Vec<Value> = ds::ds_prototype_hotspots_of(d.json.to_string(), current.clone())
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let hotspots = links
            .iter()
            .filter(|v| v["trigger"] != "after-delay")
            .filter_map(|v| {
                Some((
                    *layout.boxes.get(field(v, "from"))?,
                    string(v, "to"),
                    string(v, "trigger"),
                ))
            })
            .collect();
        let token = Rc::new(());
        let previous = prev
            .and_then(|p| ds::ds_prototype_hotspots_of(d.json.to_string(), p.current.clone()).ok())
            .and_then(|links| serde_json::from_str::<Vec<Value>>(&links).ok())
            .unwrap_or_default();
        let via = previous
            .iter()
            .find(|x| x["to"] == current && target == current);
        d.canvas.playback = Some(Playback {
            transition: via.map(|x| string(x, "transition")).unwrap_or_default(),
            duration: via
                .and_then(|x| x["duration_ms"].as_u64())
                .unwrap_or(300)
                .clamp(50, 2000),
            start,
            current,
            trail,
            hints: prev.is_none_or(|p| p.hints),
            token: token.clone(),
            name: screen.name,
            image: Arc::new(RenderImage::new(vec![image::Frame::new(image)])),
            bounds: layout.box_rect,
            hotspots,
        });
        cx.notify();
        if let Some(timer) = links.iter().find(|v| v["trigger"] == "after-delay") {
            let to = string(timer, "to");
            let delay = timer["delay_ms"].as_u64().unwrap_or(800).clamp(100, 60000);
            cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(delay))
                    .await;
                let _ = weak.update(cx, |s, cx| {
                    if s.route() == Some(Route::Page(Designs))
                        && s.hub
                            .tools
                            .pages
                            .document
                            .as_ref()
                            .filter(|d| d.presenting)
                            .and_then(|d| d.canvas.playback.as_ref())
                            .is_some_and(|v| Rc::ptr_eq(&v.token, &token))
                    {
                        s.prototype_go(&to, cx)
                    }
                });
            })
            .detach()
        }
    }
}
impl Playback {
    pub(super) fn view(&self, width: f32, cx: &Cx) -> Div {
        let b = &self.bounds;
        let scale = ((width - 84.).max(120.) / b.w.max(1.) as f32).min(620. / b.h.max(1.) as f32);
        let height = b.h as f32 * scale;
        let mut scene = hig::preview(self.image.clone(), height)
            .relative()
            .w(px(b.w as f32 * scale));
        for (i, (rect, to, trigger)) in self.hotspots.iter().enumerate() {
            let target = to.clone();
            let hover = to.clone();
            let over = trigger == "hover";
            scene = scene.child(
                div()
                    .id(("hotspot", i))
                    .absolute()
                    .cursor_pointer()
                    .left(px((rect.x - b.x) as f32 * scale))
                    .top(px((rect.y - b.y) as f32 * scale))
                    .w(px(rect.w as f32 * scale))
                    .h(px(rect.h as f32 * scale))
                    .when(self.hints, |d| d.border_1().border_color(rgb(BLUE)))
                    .hover(|d| d.border_2().border_color(rgb(BLUE)))
                    .on_hover(cx.listener(move |s, inside, _, cx| {
                        if over && *inside {
                            s.prototype_go(&hover, cx)
                        }
                    }))
                    .on_click(cx.listener(move |s, _, _, cx| s.prototype_go(&target, cx))),
            );
        }
        stack()
            .gap_2()
            .items_center()
            .child(
                row()
                    .flex_wrap()
                    .child(label(self.name.clone()))
                    .child(
                        link("back-frame", "Back", cx, |s, _, cx| {
                            s.prototype_go("back", cx)
                        })
                        .disabled(self.trail.is_empty()),
                    )
                    .child(link("restart-frame", "Restart", cx, |s, _, cx| {
                        s.prototype_go("restart", cx)
                    }))
                    .child(link("hints", "Toggle hints", cx, |s, _, cx| {
                        if let Some(p) = s
                            .hub
                            .tools
                            .pages
                            .document
                            .as_mut()
                            .and_then(|d| d.canvas.playback.as_mut())
                        {
                            p.hints ^= true;
                            cx.notify()
                        }
                    }))
                    .child(link("exit-prototype", "Exit", cx, |s, _, cx| {
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            d.presenting = false;
                            d.canvas.playback = None;
                            cx.notify()
                        }
                    })),
            )
            .child(if matches!(self.transition.as_str(), "" | "instant") {
                scene.into_any_element()
            } else {
                let motion = self.transition.clone();
                scene
                    .with_animation(
                        SharedString::from(format!("transition-{:p}", Rc::as_ptr(&self.token))),
                        Animation::new(std::time::Duration::from_millis(self.duration)),
                        move |el, t| {
                            let distance = 48. * (1. - t);
                            match motion.as_str() {
                                "slide-left" => el.left(px(distance)),
                                "slide-right" => el.left(px(-distance)),
                                "slide-up" => el.top(px(distance)),
                                "slide-down" => el.top(px(-distance)),
                                _ => el.opacity(t),
                            }
                        },
                    )
                    .into_any_element()
            })
    }
}
