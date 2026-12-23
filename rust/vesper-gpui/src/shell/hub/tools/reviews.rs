use super::*;
use crate::shell::style as hig;
use vesper_client_workbenches::engineering::{
    pr::{diff_reading, guide, merge, workbench},
    tools::run_files::{DiffRow, parse_patch},
};
pub(super) struct Review {
    query: Entity<InputState>,
    scope: &'static str,
    pub(super) target: String,
    panel: &'static str,
    file: usize,
    order: Vec<usize>,
    captions: Vec<String>,
    rows: Vec<DiffRow>,
    paired: Vec<diff_reading::SplitRowIndices>,
    pub(in crate::shell::hub) scroll: Rc<ListState>,
    wrap: bool,
    file_controls: bool,
    split: bool,
    log: Option<i64>,
    filename: String,
    patch_hash: String,
    stop: Option<usize>,
    head: String,
}
pub(super) fn target(a: &str, b: &str, n: &str) -> bool {
    valid(a)
        && !b.is_empty()
        && b != "."
        && b != ".."
        && b.len() < 180
        && b.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        && n.bytes().all(|b| b.is_ascii_digit())
        && n.parse::<u32>().is_ok_and(|n| n > 0)
}
// Disambiguate identical basenames even when the file list is closed.
fn file_captions(paths: &[String]) -> Vec<String> {
    // Count suffixes once per diff, outside the render loop.
    let mut counts = HashMap::new();
    for path in paths {
        for (i, _) in path.match_indices('/') {
            *counts.entry(&path[i + 1..]).or_insert(0) += 1;
        }
        *counts.entry(path.as_str()).or_insert(0) += 1;
    }
    paths
        .iter()
        .map(|path| {
            let file = path.rsplit('/').next().unwrap_or_default();
            let suffix = path
                .rmatch_indices('/')
                .map(|(i, _)| &path[i + 1..])
                .find(|s| counts[s] == 1)
                .unwrap_or(path);
            match suffix.rsplit_once('/') {
                Some((dir, _)) => format!("{file} · {dir}"),
                None => file.to_owned(),
            }
        })
        .collect()
}

#[core::prelude::v1::test]
fn identical_filenames_show_the_shortest_distinct_folder() {
    let names = ["desktop/app/main.rs", "mobile/app/main.rs", "mobile/lib.rs"].map(String::from);
    assert_eq!(
        file_captions(&names),
        ["main.rs · desktop/app", "main.rs · mobile/app", "lib.rs"]
    );
}

fn slug(p: &Value) -> String {
    format!(
        "{}/{}/{}",
        field(p, "owner"),
        field(p, "repo"),
        n(p, "number")
    )
}
fn edit_comment(i: usize, c: &Value, cx: &Cx) -> Button {
    let path = format!("github/prs/comments/{}", field(c, "id"));
    let text = string(c, "body");
    link(("edit-comment", i), "Edit…", cx, move |s, w, cx| {
        let path = path.clone();
        s.form(
            "Edit inline comment",
            "Save",
            vec![area("Comment", text.clone())],
            w,
            cx,
            move |s, v, w, cx| {
                let body = required(&v["Comment"])?;
                s.hub_write(
                    Method::PATCH,
                    path.clone(),
                    Some(json!({"body":body})),
                    w,
                    cx,
                );
                Ok(())
            },
        )
    })
}
impl Review {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            query: search("Filter or paste a GitHub PR URL", w, cx),
            scope: "all",
            target: String::new(),
            panel: "Files",
            file: 0,
            order: vec![],
            captions: vec![],
            rows: vec![],
            paired: vec![],
            scroll: Rc::new(ListState::new(0, ListAlignment::Top, px(200.))),
            wrap: true,
            file_controls: false,
            split: false,
            log: None,
            filename: String::new(),
            patch_hash: String::new(),
            stop: None,
            head: String::new(),
        }
    }
    pub(super) fn open(&mut self, id: String) {
        self.stop = None;
        self.target = id;
        self.panel = "Files";
        self.file = 0;
        self.log = None;
        self.filename.clear();
        self.patch_hash.clear();
        self.rows.clear();
        self.order.clear();
        self.captions.clear();
        self.paired.clear();
        self.scroll.reset(0)
    }
    pub(super) fn keys(&self) -> Keys {
        if self.target.is_empty() {
            return vec![(
                "Pull requests",
                format!(
                    "github/prs?scope={}",
                    vesper_client_workbenches::engineering::pr::workbench::scope_meta(self.scope)
                        .api_scope
                ),
            )];
        }
        let mut k = vec![("PR detail", format!("github/prs/{}", self.target))];
        if let Some(id) = self.log {
            k.push((
                "Check log",
                format!("github/prs/{}/checks/{id}/log", self.target),
            ))
        }
        k
    }
    fn count(&self) -> usize {
        if self.split {
            self.paired.len()
        } else {
            self.rows.len()
        }
    }
    fn display_mode(&mut self, split: bool) {
        if self.split == split {
            return;
        }
        let top = self.scroll.logical_scroll_top().item_ix;
        let original = if self.split {
            self.paired
                .get(top)
                .and_then(|r| r.left_index.or(r.right_index))
                .unwrap_or(0)
        } else {
            top
        };
        self.split = split;
        let pos = if split {
            self.paired
                .iter()
                .position(|r| {
                    r.left_index.is_some_and(|i| i >= original)
                        || r.right_index.is_some_and(|i| i >= original)
                })
                .unwrap_or(0)
        } else {
            original
        };
        self.scroll.reset(self.count());
        self.scroll.scroll_to(ListOffset {
            item_ix: pos,
            offset_in_item: px(0.),
        });
    }
    fn focus_stop(&self, stop: &Value) {
        let Some(line) = stop["line"].as_i64().filter(|l| *l > 0) else {
            return;
        };
        let Some(idx) = self
            .rows
            .iter()
            .position(|r| r.new_line.is_some_and(|l| l == line))
            .or_else(|| {
                self.rows
                    .iter()
                    .position(|r| r.old_line.is_some_and(|l| l == line))
            })
        else {
            return;
        };
        let index = if self.split {
            self.paired
                .iter()
                .position(|r| r.left_index == Some(idx) || r.right_index == Some(idx))
                .unwrap_or(0)
        } else {
            idx
        };
        self.scroll.scroll_to_reveal_item(index);
    }
    fn file_rows(&mut self, v: &Value, idx: usize) {
        self.file = idx;
        let file = &v["pr"]["files"][idx];
        let name = field(file, "filename");
        let hash = array(&v["guide"], "files")
            .iter()
            .find(|g| g["path"] == name)
            .map(|g| field(g, "patch_hash"))
            .unwrap_or_default();
        // A viewed-state update can reorder files without changing the current diff.
        if !hash.is_empty() && self.filename == name && self.patch_hash == hash {
            return;
        }
        self.stop = None;
        self.filename = name.into();
        self.patch_hash = hash.into();
        self.rows = parse_patch(field(file, "patch"));
        self.paired =
            diff_reading::split_rows(&self.rows.iter().map(|r| r.kind.clone()).collect::<Vec<_>>());

        self.scroll = Rc::new(ListState::new(self.count(), ListAlignment::Top, px(200.)));
    }
}
fn readiness(p: &Value) -> merge::EnPrMergeReadiness {
    merge::readiness(&merge::EnPrMergeInput {
        merged: p["merged"] == true,
        state: string(p, "state"),
        draft: p["draft"] == true,
        viewer_can_merge: p["viewer_can_merge"].as_bool(),
        repository: string(p, "repository"),
        head_ref: string(p, "head_ref"),
        base_ref: string(p, "base_ref"),
        mergeable_state: string(p, "mergeable_state"),
        merge_methods: lines(p, "merge_methods"),
        ci: serde_json::from_value(p["ci"].clone()).unwrap_or_default(),
    })
}
impl Workspace {
    pub(super) fn prepare_diff(&mut self) {
        let Some(d) = self.hub.data.get("PR detail") else {
            return;
        };
        let pr = &mut self.hub.tools.pr;
        if slug(&d["pr"]) != pr.target {
            return;
        }
        let names = array(&d["pr"], "files")
            .iter()
            .map(|v| string(v, "filename"))
            .collect::<Vec<_>>();
        let g = serde_json::from_value::<guide::EnPrGuide>(d["guide"].clone()).ok();
        if pr.head != field(&d["pr"], "head_sha") {
            pr.head = string(&d["pr"], "head_sha");
            pr.stop = None;
        }
        pr.captions = file_captions(&names);
        pr.order = guide::reading_order(&names, g.as_ref());
        let idx = names
            .iter()
            .position(|n| n == &pr.filename)
            .or_else(|| pr.order.first().copied())
            .unwrap_or_default();
        pr.file_rows(d, idx);
        pr.scroll.remeasure();
    }
    pub(super) fn pr_written(&mut self, path: &str, res: &Value) {
        if path.ends_with("/merge") {
            self.hub.notice = Some(if res["merged"] == true {
                "Merged".into()
            } else {
                format!("Merge did not complete. {}", field(res, "message"))
            })
        } else if path.ends_with("/fix-loop") && valid(field(res, "chat_id")) {
            self.hub.notice = Some("Follow-up chat started".into())
        } else if path.ends_with("/prereview") {
            self.hub.tools.pr.panel = "Review"
        }
    }
    pub(super) fn pr_side(&self, cx: &Cx) -> Div {
        let pr = &self.hub.tools.pr;
        let mut d = stack().gap_1().child(sidebar_group("Pull requests"));
        for (k, name) in [
            ("all", "All"),
            ("review_requested", "Needs my review"),
            ("authored", "Authored by me"),
            ("failing_ci", "Failing CI"),
        ] {
            d = d.child(
                side_item(k, name, pr.scope == k && pr.target.is_empty())
                    .icon(hig::icon(
                        match k {
                            "review_requested" => Glyph::Inbox,
                            "failing_ci" => Glyph::CircleAlert,
                            _ => Glyph::GitPullRequest,
                        },
                        MUTED,
                        16.,
                    ))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.hub.tools.pr.scope = k;
                        s.hub.tools.pr.open(String::new());
                        s.choose_tool(Route::Reviews, w, cx)
                    })),
            )
        }
        if !pr.target.is_empty() {
            let v = self.hub.data("PR detail");
            let files = array(&v["guide"], "files");
            let viewed = files.iter().filter(|f| f["view"] == "viewed").count();
            let total = pr.order.len();
            d = d
                .child(
                    row()
                        .mt_4()
                        .px_2()
                        .child(muted("Files by risk").flex_1())
                        .child(muted(format!("{viewed} of {total}"))),
                )
                .child(
                    div()
                        .px_2()
                        .py_2()
                        .child(hig::meter(viewed as f32 / total.max(1) as f32, GREEN)),
                );
            for &i in &pr.order {
                let name = string(&v["pr"]["files"][i], "filename");
                let short = pr.captions.get(i).unwrap_or(&name).clone();
                d = d.child(
                    side_item(("pr-file", i), short, i == pr.file)
                        .icon(
                            if files
                                .iter()
                                .any(|f| f["path"] == name && f["view"] == "viewed")
                            {
                                hig::icon(Glyph::Check, GREEN, 15.)
                            } else {
                                hig::icon(Glyph::FileText, MUTED, 15.)
                            },
                        )
                        .when_some(v["pr"]["files"][i]["additions"].as_i64(), |b, n| {
                            b.child(muted(format!("+{n}")))
                        })
                        .tooltip(name)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(v) = s.hub.data.get("PR detail") {
                                s.hub.tools.pr.file_rows(v, i);
                                s.hub.tools.pr.panel = "Files";
                                cx.notify()
                            }
                        })),
                )
            }
            let stops = array(&v["guide"], "stops");
            if !stops.is_empty() {
                d = d.child(sidebar_group("Review guide"));
                for (i, stop) in stops.iter().enumerate() {
                    let why = lines(stop, "reasons").join(" · ");
                    let name = if why.is_empty() {
                        string(stop, "path")
                    } else {
                        why
                    };
                    d = d.child(
                        side_item(
                            ("guide-stop", i),
                            format!("L{}  {name}", n(stop, "line")),
                            pr.stop == Some(i),
                        )
                        .icon(hig::icon(Glyph::CircleAlert, GOLD, 15.))
                        .tooltip(name)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            let rev = &mut s.hub.tools.pr;
                            rev.panel = "Files";
                            rev.stop = Some(i);
                            s.step_guide(0, cx);
                        })),
                    );
                }
            }
        }
        d
    }
    fn queue(&self, cx: &Cx) -> Div {
        let data = self.hub.data("Pull requests");
        let p = &self.hub.tools.pr;
        let raw = p.query.read(cx).value();
        let query = raw.to_lowercase();
        let mut d = stack().child(
            row()
                .child(heading("Pull requests"))
                .child(div().w(px(245.)).child(Input::new(&p.query))),
        );
        let mut groups = row().flex_wrap();
        for (key, name) in [
            ("all", "All"),
            ("review_requested", "To Review"),
            ("authored", "Authored"),
            ("failing_ci", "Failing CI"),
        ] {
            groups = groups.child(tab(format!("scope-{key}"), name, p.scope == key).on_click(
                cx.listener(move |s, _, w, cx| {
                    s.hub.tools.pr.scope = key;
                    s.choose_tool(Route::Reviews, w, cx)
                }),
            ))
        }
        d = d.child(groups);
        if let Some(path) = workbench::workbench_path_from_github_url(raw.trim()) {
            d = d.child(link(
                "open-url",
                format!("Open {}", path.trim_start_matches("/prs/")),
                cx,
                move |s, w, cx| {
                    s.hub
                        .tools
                        .pr
                        .query
                        .update(cx, |e, cx| e.set_value("", w, cx));
                    s.hub_open(&path, w, cx)
                },
            ));
            return body("queue", d);
        }
        if data["configured"] == false {
            d = d.child(
                card()
                    .child(label("Connect GitHub to review pull requests."))
                    .child(link("creds", "Open credentials", cx, |s, w, cx| {
                        s.hub_open("/settings/secrets", w, cx)
                    })),
            )
        }
        let mut count = 0;
        for (i, v) in array(data, "items").iter().enumerate() {
            if p.scope == "failing_ci" && v["ci_state"] != "failing" {
                continue;
            }
            let path = slug(v);
            let title = string(v, "title");
            if !format!(
                "{path} {title} {} {}",
                field(v, "author_login"),
                field(v, "head_ref")
            )
            .to_lowercase()
            .contains(&query)
            {
                continue;
            }
            count += 1;
            d = d.child(
                card()
                    .cursor_pointer()
                    .hover(|v| v.border_color(rgb(BLUE)))
                    .child(row().child(label(title).flex_1()).child(status(
                        if v["draft"] == true {
                            "draft"
                        } else {
                            field(v, "state")
                        },
                    )))
                    .child(
                        row()
                            .flex_wrap()
                            .child(
                                muted(format!(
                                    "{}  #{}    ·    {}",
                                    field(v, "repository"),
                                    n(v, "number"),
                                    field(v, "author_login")
                                ))
                                .flex_1(),
                            )
                            .child(chip(format!("+{}", n(v, "additions")), GREEN))
                            .child(chip(format!("−{}", n(v, "deletions")), RED)),
                    )
                    .id(("pr", i))
                    .on_click(
                        cx.listener(move |s, _, w, cx| s.hub_open(&format!("/prs/{path}"), w, cx)),
                    ),
            )
        }
        if count == 0 && data["configured"] == true {
            d = d.child(muted("No matching pull requests."))
        }
        for (i, p) in array(data, "pending_reviews").iter().enumerate() {
            let path = format!(
                "/prs/{}/{}/{}",
                field(p, "repo_owner"),
                field(p, "repo_name"),
                n(p, "pr_number")
            );
            d = d.child(link(
                ("pending", i),
                format!("Review proposed · {}", field(p, "title")),
                cx,
                move |s, w, cx| s.hub_open(&path, w, cx),
            ))
        }
        body("queue", d)
    }
    pub(super) fn pr_screen(&self, cx: &Cx) -> Div {
        let rev = &self.hub.tools.pr;
        if rev.target.is_empty() {
            return self.queue(cx);
        }
        let v = self.hub.data("PR detail");
        let p = &v["pr"];
        if slug(p) != rev.target {
            return stack()
                .p_5()
                .child(muted("Waiting for pull request details…"));
        }
        let wide = self.roomy(cx);
        let mut tabs = strip().when(!self.sidebar_open, |t| {
            t.child(link("queue", "‹ Queue", cx, |s, w, cx| {
                s.hub.tools.pr.open(String::new());
                s.choose_tool(Route::Reviews, w, cx)
            }))
        });
        for mode in ["Files", "Review", "Checks", "Threads", "Merge"] {
            let count = match mode {
                "Files" => array(p, "files").len(),
                "Review" => array(&v["active_review"], "comments")
                    .iter()
                    .filter(|r| matches!(field(r, "status"), "draft" | "promoted"))
                    .count(),
                "Checks" => array(p, "check_runs").len(),
                "Threads" => array(p, "threads").len(),
                _ => 0,
            };
            tabs = tabs.child(
                strip_tab(mode, mode, mode == rev.panel)
                    .when(count > 0, |b| b.child(meta(count.to_string())))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.hub.tools.pr.panel = mode;
                        cx.notify()
                    })),
            )
        }
        let files = n(p, "changed_files");
        let compact = !wide && rev.panel == "Files";
        let header = stack()
            .flex_none()
            .gap_2()
            .pt_5()
            .child(
                row()
                    .flex_wrap()
                    .child(
                        title_text(string(p, "title"))
                            .flex_1()
                            .min_w(rems(14.))
                            .when(!wide, |v| v.flex_none().w_full()),
                    )
                    .child(status(field(&p["ci"], "state")))
                    .child(
                        link("review-draft", "Review draft…", cx, |s, _, _| {
                            s.hub.tools.pr.panel = "Review"
                        })
                        .primary(),
                    )
                    .child(self.tool_actions(Route::Reviews, cx)),
            )
            .child(
                row()
                    .flex_wrap()
                    .child(
                        meta(format!(
                            "{}   ·   #{}   ·   {} → {}   ·   {files} files",
                            field(p, "repository"),
                            n(p, "number"),
                            field(p, "head_ref"),
                            field(p, "base_ref")
                        ))
                        .min_w_0()
                        .max_w_full()
                        .truncate(),
                    )
                    .child(meta(format!("+{}", n(p, "additions"))).text_color(rgb(GREEN)))
                    .child(meta(format!("−{}", n(p, "deletions"))).text_color(rgb(RED))),
            )
            .when(compact, |_| {
                stack()
                    .flex_none()
                    .gap_1()
                    .pt_1()
                    .child(
                        row()
                            .child(
                                label(format!("#{} · {}", n(p, "number"), field(p, "title")))
                                    .flex_1()
                                    .min_w_0()
                                    .truncate(),
                            )
                            .child(status(field(&p["ci"], "state")))
                            .child(self.tool_actions(Route::Reviews, cx)),
                    )
                    .child(
                        meta(format!(
                            "{} → {}",
                            field(p, "head_ref"),
                            field(p, "base_ref")
                        ))
                        .whitespace_normal(),
                    )
            })
            .child(tabs);
        let inner = match rev.panel {
            "Files" => self.reader(v, cx),
            "Review" => body("reviews", self.reviews(v, cx)),
            "Checks" => body("checks", self.checks(p, cx)),
            "Threads" => body("threads", self.threads(p, cx)),
            _ => body("merge", self.merge_pr(p, cx)),
        };
        if !wide {
            return stack().flex_1().child(
                stack()
                    .id("compact-pr")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_3()
                    .gap_3()
                    .child(header)
                    .child(inner.flex_none().h(rems(32.)).min_h(px(560.))),
            );
        }
        stack()
            .flex_1()
            .px(px(28.))
            .pb_4()
            .gap_4()
            .child(header)
            .child(inner)
    }
    pub(in crate::shell) fn guide_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Cx) {
        if self.hub.tools.form.is_some()
            || self.hub.tools.pr.panel != "Files"
            || self.palette.is_some()
            || !e.keystroke.modifiers.alt
        {
            return;
        }
        match e.keystroke.key.as_str() {
            "down" => self.step_guide(1, cx),
            "up" => self.step_guide(-1, cx),
            _ => return,
        }
        cx.stop_propagation()
    }
    fn step_guide(&mut self, delta: isize, cx: &mut Cx) {
        let Some(data) = self.hub.data.get("PR detail") else {
            return;
        };
        let rev = &mut self.hub.tools.pr;
        let stops = array(&data["guide"], "stops");
        if stops.is_empty()
            || slug(&data["pr"]) != rev.target
            || field(&data["pr"], "head_sha") != rev.head
        {
            return;
        }
        let index = rev
            .stop
            .map_or(if delta < 0 { stops.len() - 1 } else { 0 }, |i| {
                (i as isize + delta).rem_euclid(stops.len() as isize) as usize
            });
        let stop = &stops[index];
        if let Some(file) = array(&data["pr"], "files")
            .iter()
            .position(|f| f["filename"] == stop["path"])
        {
            rev.file_rows(data, file);
            rev.stop = Some(index);
            rev.focus_stop(stop);
            cx.notify();
        }
    }
    fn reader(&self, v: &Value, cx: &Cx) -> Div {
        let rev = &self.hub.tools.pr;
        let file = &v["pr"]["files"][rev.file];
        let name = string(file, "filename");
        let g = array(&v["guide"], "files")
            .iter()
            .find(|g| g["path"] == name)
            .unwrap_or(&Value::Null);
        let viewed = g["view"] == "viewed";
        let patch = string(g, "patch_hash");
        let path = format!("github/prs/{}/viewed", rev.target);
        let compact = !self.roomy(cx);
        let show_controls = !compact || rev.file_controls;
        let mut bar = row()
            .flex_wrap()
            .p_2()
            .bg(rgb(SURFACE))
            .child(
                div()
                    .font_family("Menlo")
                    .text_size(rems(0.8125))
                    .child(if compact {
                        rev.captions
                            .get(rev.file)
                            .filter(|s| s.contains(" · "))
                            .cloned()
                            .unwrap_or_else(|| name.clone())
                    } else {
                        name.clone()
                    })
                    .when(compact, |d| d.w_full().whitespace_normal().flex_none())
                    .when(!compact, |d| d.min_w(px(105.)).truncate().flex_1()),
            )
            .child(
                link("copy-path", "", cx, {
                    let path = name.clone();
                    move |s, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                        s.hub.notice = Some("File path copied".into());
                    }
                })
                .icon(Glyph::Copy)
                .tooltip(name.clone())
                .accessibility_label(format!("Copy path {name}")),
            )
            .when(!field(g, "level").is_empty(), |r| {
                r.child(meta(format!("{} risk", field(g, "level"))).text_color(rgb(GOLD)))
            });
        for delta in [-1, 1] {
            let next = rev
                .order
                .iter()
                .position(|idx| *idx == rev.file)
                .and_then(|at| at.checked_add_signed(delta))
                .and_then(|i| rev.order.get(i));
            let hint = if delta < 0 {
                "Previous file"
            } else {
                "Next file"
            };
            bar = bar.child(
                hig::chevron(("pr-file", (delta + 1) as usize), delta > 0, hint)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let pr = &mut s.hub.tools.pr;
                        if let Some(idx) = pr
                            .order
                            .iter()
                            .position(|i| *i == pr.file)
                            .and_then(|i| i.checked_add_signed(delta))
                            .and_then(|i| pr.order.get(i))
                            && let Some(data) = s.hub.data.get("PR detail")
                        {
                            pr.file_rows(data, *idx)
                        }
                        cx.notify()
                    }))
                    .disabled(next.is_none()),
            )
        }
        if compact {
            bar = bar.child(link(
                "file-controls",
                if show_controls { "Less" } else { "Options…" },
                cx,
                |ws, _, cx| {
                    ws.hub.tools.pr.file_controls ^= true;
                    cx.notify()
                },
            ));
        }
        if show_controls {
            for (key, split) in [("Unified", false), ("Split", true)] {
                bar = bar.child(tab(key, key, rev.split == split).on_click(cx.listener(
                    move |s, _, _, cx| {
                        s.hub.tools.pr.display_mode(split);
                        cx.notify()
                    },
                )));
            }
            bar = bar
                .child(link(
                    "wrap",
                    if rev.wrap {
                        "Wrap lines ✓"
                    } else {
                        "Wrap lines"
                    },
                    cx,
                    |s, _, _| {
                        let pr = &mut s.hub.tools.pr;
                        pr.wrap = !pr.wrap;
                        pr.scroll.remeasure();
                    },
                ))
                .child(
                    link(
                        "viewed",
                        if viewed { "✓ Viewed" } else { "Mark viewed" },
                        cx,
                        move |s, w, cx| {
                            s.hub_write(
                                Method::PUT,
                                path.clone(),
                                Some(json!({"path":name,"patch_hash":patch,"viewed":!viewed})),
                                w,
                                cx,
                            )
                        },
                    )
                    .disabled(field(g, "patch_hash").is_empty()),
                );
        }
        let mut root = panel().flex_1().overflow_hidden().child(bar);
        let mut footer = None;
        let stops = array(&v["guide"], "stops");
        if !stops.is_empty() {
            let index = rev
                .stop
                .filter(|i| *i < stops.len() && stops[*i]["path"] == rev.filename)
                .or_else(|| stops.iter().position(|s| s["path"] == rev.filename));
            let mut guide = row()
                .px_3()
                .gap_2()
                .child(hig::icon(Glyph::CircleAlert, GOLD, 15.));
            if let Some(i) = index {
                let stop = &stops[i];
                let mut detail = lines(stop, "reasons");
                detail.extend(array(stop, "evidence").iter().map(|e| string(e, "label")));
                let why = format!(
                    "Risk {} of {}  ·  L{}  {}",
                    i + 1,
                    stops.len(),
                    n(stop, "line"),
                    detail.join(" · ")
                );
                guide = guide.child(meta(why).flex_1().min_w_0().truncate());
            } else {
                guide = guide.child(meta(format!("{} risks in other files", stops.len())).flex_1());
            }
            for (id, name, delta, tip) in [
                ("prior-stop", "↑", -1isize, "Previous risk · ⌥↑"),
                ("next-stop", "Next risk ↓", 1, "Next risk · ⌥↓"),
            ] {
                guide = guide.child(
                    link(id, name, cx, move |s, _, cx| {
                        s.hub.tools.pr.stop = index;
                        s.step_guide(delta, cx);
                    })
                    .tooltip(tip)
                    .text_color(rgb(BLUE)),
                );
            }
            footer = Some(guide.border_t_1().border_color(rgb(BORDER)).py_1());
        }
        let split = rev.split;
        if rev.count() == 0 {
            return root.child(muted("No text patch available for this file.").p_5());
        }
        let owner = cx.entity();
        root = root.child(
            list((*rev.scroll).clone(), move |i, _, cx| {
                owner.update(cx, |s, cx| {
                    let pr = &s.hub.tools.pr;
                    let mut line = row().items_start().gap_0().w_full().flex_none();
                    if split {
                        if let Some(pair) = pr.paired.get(i) {
                            line = line
                                .child(s.code_cell(pair.left_index, true, cx))
                                .child(s.code_cell(pair.right_index, false, cx));
                        }
                    } else {
                        line = line.child(s.code_cell(Some(i), false, cx));
                    }
                    line.into_any_element()
                })
            })
            .flex_1()
            .min_h_0(),
        );
        root.children(footer)
    }
    fn code_cell(&self, idx: Option<usize>, left: bool, cx: &Cx) -> Div {
        let cell = row()
            .gap_1()
            .items_start()
            .flex_none()
            .min_h(rems(1.5))
            .w_full()
            .pr_2()
            .font_family("Menlo")
            .text_size(rems(0.875))
            .line_height(rems(1.5));
        let pr = &self.hub.tools.pr;
        let Some(i) = idx else { return cell.flex_1() };
        let Some(line) = pr.rows.get(i) else {
            return cell;
        };
        let (bg, sign) = match line.kind.as_str() {
            "addition" => (hig::POSITIVE, "+"),
            "deletion" => (hig::NEGATIVE, "−"),
            "hunk" => (hig::SELECTED, ""),
            _ => (BG, " "),
        };
        let (side, no) = if left || line.new_line.is_none() {
            ("LEFT", line.old_line)
        } else {
            ("RIGHT", line.new_line)
        };
        let number = |n: Option<i64>| {
            muted(n.map(|x| x.to_string()).unwrap_or_default())
                .w(rems(2.6))
                .flex_none()
                .text_right()
        };
        let c = cell
            .bg(rgb(bg))
            .child(number(if pr.split { no } else { line.old_line }))
            .when(!pr.split, |c| c.child(number(line.new_line)))
            .child(
                muted(sign)
                    .w(rems(1.))
                    .flex_none()
                    .text_color(rgb(match sign {
                        "+" => GREEN,
                        "−" => RED,
                        _ => MUTED,
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(!pr.wrap, |v| v.truncate())
                    .when(pr.wrap, |v| v.whitespace_normal())
                    .child(line.text.clone()),
            );
        let Some(no) = no else {
            return stack().flex_1().child(c);
        };
        let mut result = stack().flex_1().child(
            c.id((if left { "left" } else { "right" }, i))
                .cursor_pointer()
                .hover(|v| v.bg(rgb(hig::HOVER)))
                .on_click(cx.listener(move |s, _, w, cx| s.inline(i, side, no, w, cx))),
        );
        let active = &self.hub.data("PR detail")["active_review"];
        for (j, c) in array(active, "comments").iter().enumerate() {
            if !matches!(field(c, "status"), "draft" | "promoted")
                || c["path"] != pr.filename
                || !valid(field(c, "id"))
            {
                continue;
            }
            let is_left = c["side"] == "LEFT";
            if if pr.split {
                left != is_left || n(c, "line") != no
            } else {
                (if is_left {
                    line.old_line
                } else {
                    line.new_line
                }) != Some(n(c, "line"))
            } {
                continue;
            }
            if c["review_id"] != active["draft"]["id"] || active["draft"]["head_sha"] != pr.head {
                continue;
            }
            result = result.child(
                stack()
                    .bg(rgb(hig::RAISED))
                    .mx_4()
                    .my_1()
                    .p_3()
                    .rounded_lg()
                    .child(
                        row()
                            .child(
                                meta(format!("Draft  ·  Line {}", n(c, "line")))
                                    .text_color(rgb(BLUE))
                                    .flex_1(),
                            )
                            .child(edit_comment(j, c, cx)),
                    )
                    .child(div().child(string(c, "body"))),
            );
        }
        result
    }
    fn inline(&mut self, i: usize, side: &'static str, no: i64, w: &mut Window, cx: &mut Cx) {
        let pr = &self.hub.tools.pr;
        let p = &self.hub.data("PR detail")["pr"];
        let file = string(&p["files"][pr.file], "filename");
        let head = string(p, "head_sha");
        let path = format!("github/prs/{}/comments", pr.target);
        let Some(line) = pr.rows.get(i) else { return };
        self.form(
            format!("{file} · {} {no}", if side=="LEFT" && line.kind=="deletion" {"Removed line"}else if side=="LEFT"{"Original line"}else{"New line"}),
            "Save comment",
            vec![area("Selected line", line.text.clone()), area("Comment", "")],
            w,
            cx,
            move |s, v, w, cx| {
                s.hub_write(
                    Method::POST,
                    path.clone(),
                    Some(json!({"path":file,"line":no,"side":side,"head_sha":head,"body":required(&v["Comment"])?})),
                    w,
                    cx,
                );
                Ok(())
            },
        )
    }
    fn reviews(&self, v: &Value, cx: &Cx) -> Div {
        let p = &v["pr"];
        let a = &v["active_review"];
        let base = format!("github/prs/{}", slug(p));
        let draft = &a["draft"];
        let mut bar = row().flex_wrap().child(link("ai", "Run pre-review…", cx, {
            let path = format!("{base}/prereview");
            move |s, _, cx| {
                s.ask(
                    "Start a four-angle pre-review?".into(),
                    Method::POST,
                    path.clone(),
                    Some(json!({})),
                    cx,
                )
            }
        }));
        for (event, title) in [
            ("COMMENT", "Comment"),
            ("APPROVE", "Approve"),
            ("REQUEST_CHANGES", "Request changes"),
        ] {
            let path = format!("{base}/review");
            let text = string(draft, "draft_body");
            let head = string(p, "head_sha");
            let base = string(p, "base_sha");
            let title_pr = string(p, "title");
            let url = string(p, "url");
            bar = bar.child(link(event, title, cx, move |s, w, cx| {
                let (path, head, base, title_pr, url) = (path.clone(), head.clone(), base.clone(), title_pr.clone(), url.clone());
                s.form(format!("Draft · {title}"), "Save draft", vec![area("Review", text.clone())], w, cx, move |s, v, w, cx| {
                    s.hub_write(
                        Method::PUT,
                        path.clone(),
                        Some(json!({"head_sha":head,"base_sha":base,"title":title_pr,"pr_url":url,"event":event,"body":v["Review"]})),
                        w,
                        cx,
                    );
                    Ok(())
                })
            }))
        }
        let mut d = stack().child(bar).child(
            card()
                .child(label("Description"))
                .child(div().child(string(p, "body"))),
        );
        let latest = &a["latest_prereview"];
        if latest.is_object() {
            d = d.child(
                card()
                    .child(label("Pre-review"))
                    .child(status(field(latest, "status")))
                    .child(div().child(string(latest, "summary_md"))),
            )
        }
        for (i, r) in std::iter::once(draft)
            .chain(array(a, "pending_reviews"))
            .filter(|r| valid(field(r, "id")))
            .enumerate()
        {
            let path = format!("github/prs/reviews/{}", field(r, "id"));
            let reject = format!("{path}/reject");
            let event = string(r, "draft_event");
            let head = string(r, "head_sha");
            let stale = head.is_empty() || head != field(p, "head_sha");
            let target = slug(p);
            let mut c = card()
                .child(label(format!("{}   ·   {}", field(r, "status"), event)))
                .child(div().child(string(r, "draft_body")));
            if stale {
                c = c.child(
                    muted("The head changed. Recheck the diff and save a new draft.")
                        .text_color(rgb(GOLD)),
                )
            }
            let count = array(a, "comments")
                .iter()
                .filter(|comment| {
                    comment["review_id"] == r["id"]
                        && matches!(field(comment, "status"), "draft" | "promoted")
                })
                .count();
            let submit = link(("submit", i), "Submit to GitHub…", cx, move |s, _, cx| {
                let title = format!(
                    "Submit {event} with {count} inline comments to GitHub for {target} at {head}?"
                );
                s.ask(
                    title,
                    Method::POST,
                    format!("{path}/submit"),
                    Some(json!({"commit_id":head})),
                    cx,
                )
            })
            .disabled(stale);
            let reject = link(("reject", i), "Reject…", cx, move |s, _, cx| {
                s.ask(
                    "Reject this review?".into(),
                    Method::POST,
                    reject.clone(),
                    None,
                    cx,
                )
            });
            d = d.child(c.child(row().child(submit).child(reject)))
        }
        for (i, c) in array(a, "comments").iter().enumerate() {
            let mut card = card()
                .child(
                    row()
                        .child(label(format!("{} · {}", field(c, "path"), n(c, "line"))))
                        .child(status(field(c, "status"))),
                )
                .child(div().child(string(c, "body")));
            if matches!(field(c, "status"), "draft" | "promoted") && valid(field(c, "id")) {
                let path = format!("github/prs/comments/{}", field(c, "id"));
                let delete = path.clone();
                let edit = edit_comment(i, c, cx);
                let remove = link(("delete-comment", i), "Delete…", cx, move |s, _, cx| {
                    s.ask(
                        "Delete this draft comment?".into(),
                        Method::DELETE,
                        delete.clone(),
                        None,
                        cx,
                    )
                });
                card = card.child(row().child(edit).child(remove));
            }
            for act in ["promote", "dismiss"] {
                let path = format!("github/prs/comments/{}/{act}", field(c, "id"));
                if c["status"] == "suggested" && valid(field(c, "id")) {
                    card = card.child(link((act, i), act, cx, move |s, w, cx| {
                        s.hub_write(Method::POST, path.clone(), Some(json!({})), w, cx)
                    }))
                }
            }
            d = d.child(card)
        }
        d
    }
    fn threads(&self, p: &Value, cx: &Cx) -> Div {
        let mut d = stack().child(heading("Conversations"));
        for (i, t) in array(p, "threads").iter().enumerate() {
            let root = n(t, "root_id");
            let path = format!("github/prs/{}/threads", slug(p));
            let rp = format!("{path}/reply");
            let id = string(t, "thread_node_id");
            let resolved = t["resolved"] == true;
            let mut c = card().child(label(format!(
                "{}   ·   {}",
                field(t, "path"),
                n(t, "line")
            )));
            for comment in array(t, "comments") {
                c = c
                    .child(muted(string(comment, "author_login")))
                    .child(div().child(string(comment, "body")))
            }
            d = d.child(
                c.child(
                    row()
                        .child(link(("reply", i), "Reply…", cx, move |s, w, cx| {
                            let path = rp.clone();
                            s.form(
                                "Reply on GitHub",
                                "Post reply",
                                vec![area("Reply", "")],
                                w,
                                cx,
                                move |s, v, w, cx| {
                                    s.hub_write(
                                        Method::POST,
                                        path.clone(),
                                        Some(json!({
                                            "in_reply_to_id":root,
                                            "body":required(&v["Reply"])?
                                        })),
                                        w,
                                        cx,
                                    );
                                    Ok(())
                                },
                            )
                        }))
                        .child(
                            link(
                                ("resolve", i),
                                if resolved { "Reopen…" } else { "Resolve…" },
                                cx,
                                move |s, _, cx| {
                                    s.ask(
                                        "Update this conversation on GitHub?".into(),
                                        Method::POST,
                                        format!("{path}/resolve"),
                                        Some(json!({"thread_node_id":id,"resolved":!resolved})),
                                        cx,
                                    )
                                },
                            )
                            .disabled(field(t, "thread_node_id").is_empty()),
                        ),
                ),
            )
        }
        d.when(array(p, "threads").is_empty(), |v| {
            v.child(muted("No review conversations yet."))
        })
    }
    fn checks(&self, p: &Value, cx: &Cx) -> Div {
        let mut d = stack().child(heading("Checks"));
        for (i, c) in array(p, "check_runs").iter().enumerate() {
            let id = n(c, "id");
            let mut view = card()
                .child(
                    row()
                        .child(label(string(c, "name")).flex_1())
                        .child(status(field(c, "conclusion")))
                        .child(link(("check", i), "Log", cx, move |s, w, cx| {
                            s.hub.tools.pr.log = Some(id);
                            s.hub.data.remove("Check log");
                            s.refresh_hub(w, cx)
                        })),
                )
                .child(muted(string(c, "summary")));
            let log = self.hub.data("Check log");
            if self.hub.tools.pr.log == Some(id) && n(log, "check_run_id") == id {
                for (index, file) in array(p, "files").iter().enumerate() {
                    let name = field(file, "filename");
                    if !name.is_empty() && field(log, "log").contains(name) {
                        let name = name.to_owned();
                        view = view.child(link(
                            ("log-file", index),
                            format!("Review {name}"),
                            cx,
                            move |s, _, cx| {
                                let v = s.hub.data("PR detail").clone();
                                if let Some(index) = array(&v["pr"], "files")
                                    .iter()
                                    .position(|f| f["filename"] == name)
                                {
                                    s.hub.tools.pr.file_rows(&v, index);
                                    s.hub.tools.pr.panel = "Files";
                                    cx.notify()
                                }
                            },
                        ));
                    }
                }
                view = view.child(
                    div()
                        .font_family("Menlo")
                        .text_xs()
                        .child(string(log, "log")),
                )
            }
            d = d.child(view)
        }
        for mode in ["ci", "review"] {
            let path = format!("github/prs/{}/fix-loop", slug(p));
            d = d.child(link(
                mode,
                format!("Start {mode} follow-up…"),
                cx,
                move |s, _, cx| {
                    s.ask(
                        "Start a chat to address this pull request?".into(),
                        Method::POST,
                        path.clone(),
                        Some(json!({"mode":mode})),
                        cx,
                    )
                },
            ))
        }
        d
    }
    fn merge_pr(&self, p: &Value, cx: &Cx) -> Div {
        let state = readiness(p);
        let head = string(p, "head_sha");
        let mut d = stack()
            .child(heading(state.headline))
            .child(muted(state.detail));
        for method in merge::methods(&lines(p, "merge_methods")) {
            let path = format!("github/prs/{}/merge", slug(p));
            let target = slug(p);
            let sha = head.clone();
            d = d.child(
                link(method.clone(), merge::method_label(&method), cx, move |s, _, cx| {
                    s.ask(
                        format!("Merge {target} with {method} at {sha}?"),
                        Method::POST,
                        path.clone(),
                        Some(json!({"method":method,"expected_head_sha":sha,"allow_non_green":false})),
                        cx,
                    )
                })
                .disabled(!state.can_merge || head.is_empty()),
            )
        }
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_links_require_one_repository_and_a_positive_pr_number() {
        assert!(target("team", "some.project-1", "7"));
        for (a, b, c) in [
            ("..", "repo", "1"),
            ("org", "repo/name", "1"),
            ("org", "..", "1"),
            ("org", "repo", "0"),
            ("org", "repo", "+9"),
        ] {
            assert!(!target(a, b, c))
        }
    }

    #[test]
    fn merge_respects_branch_protection_and_access() {
        let mut p = json!({"state":"open","mergeable_state":"clean","viewer_can_merge":true,"ci":{"state":"passing"}});
        assert!(readiness(&p).can_merge);
        for k in ["dirty", "behind", "blocked"] {
            p["mergeable_state"] = json!(k);
            assert!(!readiness(&p).can_merge)
        }
        p["mergeable_state"] = json!("clean");
        p["viewer_can_merge"] = json!(false);
        assert!(!readiness(&p).can_merge)
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn refresh_preserves_the_diff_and_merge_requires_confirmation_at_the_displayed_head(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(760.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut s = Workspace::new(w, cx);
                s.show_route(Route::Reviews, w, cx);
                s.tool_fixture(Route::Reviews, 1000, cx);
                let pr = &s.hub.tools.pr;
                let old = pr.scroll.clone();
                assert_eq!(pr.rows[2].old_line, Some(2));
                assert_eq!(pr.rows[3].new_line, Some(2));
                assert!(
                    pr.paired
                        .iter()
                        .any(|p| p.left_index == Some(2) && p.right_index == Some(3))
                );
                let v = s.hub.data.get_mut("PR detail").unwrap();
                let p = &mut v["pr"];
                p["mergeable_state"] = json!("clean");
                p["viewer_can_merge"] = json!(true);
                p["merge_methods"] = json!(["squash"]);
                p["files"]
                    .as_array_mut()
                    .unwrap()
                    .insert(0, json!({"filename":"aaa.rs"}));
                v["active_review"] =
                    json!({"draft":{"id":"draft","head_sha":"older","draft_event":"APPROVE"}});
                s.prepare_diff();
                assert_eq!(s.hub.tools.pr.file, 1);
                assert!(std::rc::Rc::ptr_eq(&old, &s.hub.tools.pr.scroll));
                let file = s.hub.tools.pr.filename.clone();
                s.hub.data.get_mut("PR detail").unwrap()["guide"]["stops"] = json!([
                    {"path":file,"line":1,"reason":"First"},
                    {"path":file,"line":2,"reason":"Second"}
                ]);
                s.step_guide(1, cx);
                assert_eq!(s.hub.tools.pr.stop, Some(0));
                s.hub.tools.pr.display_mode(true);
                s.step_guide(1, cx);
                assert_eq!(s.hub.tools.pr.stop, Some(1));
                s.hub.data.get_mut("PR detail").unwrap()["pr"]["head_sha"] = json!("changed");
                s.prepare_diff();
                assert_eq!(s.hub.tools.pr.stop, None);
                s.hub.data.get_mut("PR detail").unwrap()["pr"]["head_sha"] = json!("1234");
                s.prepare_diff();
                s
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let view = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        for name in [
            "hub-Review",
            "hub-Submit to GitHub…",
            "hub-Merge",
            "hub-Squash and merge",
        ] {
            let point = ui.debug_bounds(name).expect(name).center();
            ui.simulate_click(point, Default::default());
            ui.run_until_parked();
            ui.read(|cx| {
                let hub = &view.read(cx).hub;
                assert!(!hub.busy);
                if name == "hub-Squash and merge" {
                    let action = hub.confirmation.as_ref().unwrap();
                    assert_eq!(action.path, "github/prs/studio/project/42/merge");
                    assert_eq!(
                        action.body.as_ref().unwrap(),
                        &json!({"method":"squash","expected_head_sha":"1234","allow_non_green":false})
                    );
                } else {
                    assert!(hub.confirmation.is_none());
                }
            })
        }
    }
}
