//! Account-scoped chat preview cache. A row's keyed state pins its entries
//! while visible. The LRU keeps recent and in-flight entries across tab changes.
//! Workspace resets Media on sign out, so another account cannot inherit them.
use super::*;
use briefing::PreviewImageLoad;
use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    time::{Duration, Instant},
};
use vesper_transport::Method;

#[derive(Default, Clone)]
pub(in crate::shell) struct PreviewCache(Rc<RefCell<Entries>>);

#[derive(Default)]
struct Entries {
    metadata: VecDeque<(String, Entity<Batch>)>,
    images: VecDeque<(String, Entity<Photo>)>,
}

#[derive(Default)]
struct Batch {
    value: Value,
    revision: Option<usize>,
    loading: bool,
    fetched: Option<Instant>,
}

struct Photo {
    value: PreviewImageLoad,
    hashes: Vec<u64>,
    failed: Option<Instant>,
    presented: std::cell::Cell<Option<Instant>>,
}

const RETRY: Duration = Duration::from_secs(15);

fn retain<T: 'static>(
    entries: &mut VecDeque<(String, Entity<T>)>,
    key: &str,
    limit: usize,
    valid: impl Fn(&Entity<T>, &App) -> bool,
    cx: &mut App,
    create: impl FnOnce(&mut App) -> Entity<T>,
) -> Entity<T> {
    let value = entries
        .iter()
        .position(|(id, _)| id == key)
        .and_then(|i| entries.remove(i))
        .map(|(_, v)| v)
        .filter(|v| valid(v, cx))
        .unwrap_or_else(|| create(cx));
    if entries.len() >= limit {
        entries.pop_front();
    }
    entries.push_back((key.to_owned(), value.clone()));
    value
}

fn live_path(chat: &str, turn: &str) -> String {
    format!("/api/v1/chats/{chat}/turns/{turn}/link-previews")
}

// Compare brightness gradients at full frame and two modest center crops.
// A flat tile doesn't have enough information to identify a photograph.
fn fingerprints(bytes: &[u8]) -> Vec<u64> {
    let Ok(frame) = image::load_from_memory_with_format(bytes, image::ImageFormat::Png) else {
        return vec![];
    };
    let small = frame.thumbnail_exact(90, 80).into_luma8();
    [0, 4, 8]
        .into_iter()
        .filter_map(|margin| {
            let crop =
                image::imageops::crop_imm(&small, margin, margin, 90 - 2 * margin, 80 - 2 * margin);
            let grid = image::imageops::thumbnail(&*crop, 9, 8);
            let mut hash = 0u64;
            for row in grid.rows() {
                let mut left = None;
                for pixel in row {
                    if let Some(previous) = left {
                        hash = (hash << 1) | u64::from(previous > pixel[0]);
                    }
                    left = Some(pixel[0]);
                }
            }
            (10..=54).contains(&hash.count_ones()).then_some(hash)
        })
        .collect()
}

impl PreviewCache {
    pub(super) fn mark(
        &self,
        source: &str,
        image: &Image,
        cx: &App,
    ) -> vesper_client_chat::chat::photos::Seen {
        let hashes = self
            .0
            .borrow()
            .images
            .iter()
            .map(|(_, v)| v.read(cx))
            .find(|p| matches!(&p.value,PreviewImageLoad::Ready(im,_) if im.id()==image.id()))
            .map(|p| p.hashes.clone())
            .unwrap_or_default();
        let source = source
            .split('#')
            .next()
            .unwrap_or(source)
            .trim_end_matches('/')
            .to_owned();
        vesper_client_chat::chat::photos::Seen {
            source,
            pixels: image.id(),
            hashes,
        }
    }

    /// Preserve what is already visible while the final request refreshes
    /// the saved links. Only the same run with a matching prefix is adopted.
    pub(in crate::shell) fn adopt(
        &self,
        epoch: u64,
        chat: &str,
        turn: &str,
        segment: i64,
        message: &str,
    ) {
        let key = format!("{epoch}-{segment}-{}", live_path(chat, turn));
        let mut cache = self.0.borrow_mut();
        if let Some((entry, _)) = cache.metadata.iter_mut().find(|(k, _)| *k == key) {
            *entry = format!("{epoch}-0-/api/v1/chat-messages/{message}/link-previews");
        }
    }

    // Keep the first presentation time with the cached raster. Reopening a
    // tab or moving from a streaming reply to its saved row must not replay it.
    pub(super) fn opacity(&self, image: &Image, still: bool, w: &Window, cx: &App) -> f32 {
        let entries = self.0.borrow();
        let Some(photo) =
            entries.images.iter().map(|(_, slot)| slot.read(cx)).find(
                |p| matches!(&p.value, PreviewImageLoad::Ready(im,_) if im.id() == image.id()),
            )
        else {
            return 1.;
        };
        let start = photo.presented.get().unwrap_or_else(Instant::now);
        photo.presented.set(Some(start));
        if still {
            return 1.;
        }
        let t = (start.elapsed().as_secs_f32() / FADE.as_secs_f32()).min(1.);
        if t < 1. {
            w.request_animation_frame();
        }
        1. - (1. - t).powi(3)
    }

    pub(super) fn image(
        &self,
        client: &crate::live::Client,
        epoch: u64,
        path: &str,
        w: &mut Window,
        cx: &mut App,
    ) -> PreviewImageLoad {
        let key = format!("preview-image-{epoch}-{path}");
        let slot = w.use_keyed_state(key.clone(), cx, |w, cx| {
            // Each raster is already bounded by the preview decoder. Keep
            // enough for several recent galleries, including pending requests.
            retain(
                &mut self.0.borrow_mut().images,
                &key,
                32,
                |v, cx| v.read(cx).failed.is_none_or(|at| at.elapsed() < RETRY),
                cx,
                |cx| {
                    cx.new(|cx| {
                        let rx = client.preview(path.to_owned());
                        let executor = cx.background_executor().clone();
                        cx.spawn_in(w, async move |this, cx| {
                            let value = match rx.recv().await {
                                Ok(Ok(crate::live::media::Preview::Png(bytes))) => {
                                    let dims =
                                        vesper_client_chat::chat::topic_images::png_dimensions(
                                            &bytes,
                                        );
                                    PreviewImageLoad::Ready(
                                        Arc::new(Image::from_bytes(ImageFormat::Png, bytes)),
                                        dims,
                                    )
                                }
                                _ => PreviewImageLoad::Failed,
                            };
                            let hashes = match &value {
                                PreviewImageLoad::Ready(im, _) => {
                                    let im = im.clone();
                                    executor.spawn(async move { fingerprints(&im.bytes) }).await
                                }
                                _ => vec![],
                            };
                            let _ = this.update_in(cx, |photo: &mut Photo, w, cx| {
                                photo.hashes = hashes;
                                photo.failed =
                                    matches!(value, PreviewImageLoad::Failed).then(Instant::now);
                                photo.value = value;
                                cx.notify();
                                w.refresh();
                            });
                        })
                        .detach();
                        Photo {
                            value: PreviewImageLoad::Loading,
                            hashes: vec![],
                            failed: None,
                            presented: Default::default(),
                        }
                    })
                },
            )
        });
        slot.read(cx).read(cx).value.clone()
    }
}

impl Reply {
    pub(super) fn previews(&self, w: &mut Window, cx: &mut App) -> Value {
        self.preview_batch(w, cx).unwrap_or_default()
    }

    fn preview_batch(&self, w: &mut Window, cx: &mut App) -> Option<Value> {
        let owner = self.owner.upgrade()?;
        let ws = owner.read(cx);
        let doc = self.current(ws)?;
        let cache = ws.media.previews.clone();
        let client = ws.client.clone()?;
        let (path, segment, revision) = if let Some((turn, segment)) = &self.live {
            let chat = doc
                .existing
                .as_deref()
                .filter(|s| briefing::identifier(s))?;
            if !briefing::identifier(turn) {
                return None;
            }
            let revision = doc.session.as_ref()?.preview_revision(chat);
            if revision == 0 {
                return None;
            }
            (live_path(chat, turn), *segment, revision)
        } else {
            let id = self
                .message
                .as_deref()
                .filter(|s| briefing::identifier(s))?;
            (format!("/api/v1/chat-messages/{id}/link-previews"), 0, 0)
        };
        let key = format!("{}-{segment}-{path}", ws.account.epoch);
        Some(cache.metadata(&client, key, path, revision, w, cx))
    }
}

impl PreviewCache {
    pub(super) fn metadata(
        &self,
        client: &crate::live::Client,
        key: String,
        path: String,
        revision: usize,
        w: &mut Window,
        cx: &mut App,
    ) -> Value {
        let plan = path.ends_with("/link-previews");
        let client = client.clone();

        let slot = w.use_keyed_state(key.clone(), cx, |_, cx| {
            retain(
                &mut self.0.borrow_mut().metadata,
                &key,
                96,
                |_, _| true,
                cx,
                |cx| cx.new(|_| Batch::default()),
            )
        });
        let state = slot.read(cx).clone();
        let batch = state.read(cx);
        let ttl = if batch.value["unavailable"] == true {
            RETRY
        } else {
            Duration::from_secs(300)
        };
        let mut value = batch.value.clone();
        let mut loading = batch.loading;
        if !batch.loading
            && (batch.revision != Some(revision)
                || batch.fetched.is_some_and(|t| t.elapsed() >= ttl))
        {
            loading = true;
            state.update(cx, |batch, cx| {
                batch.loading = true;
                batch.revision = Some(revision);
                let request = if plan {
                    format!("{path}?plan=true")
                } else {
                    path.clone()
                };
                let rx = client.request(Method::GET, request, None);
                cx.spawn_in(w, async move |this, cx| {
                    use futures_util::{StreamExt, stream};
                    let mut result = rx.recv().await.ok().and_then(Result::ok);
                    // Older servers ignore the query and return a normal batch.
                    if plan && let Some(count) = result.as_ref().and_then(|v| v["count"].as_u64()) {
                        let mut rows = vec![None; count.min(12) as usize];
                        let mut jobs = stream::iter(0..rows.len())
                            .map(|i| {
                                let rx =
                                    client.request(Method::GET, format!("{path}?index={i}"), None);
                                async move { (i, rx.recv().await.ok().and_then(Result::ok)) }
                            })
                            .buffer_unordered(6);
                        let mut failed = false;
                        while let Some((i, response)) = jobs.next().await {
                            let Some(row) = response.and_then(|v| v["previews"].get(0).cloned())
                            else {
                                failed = true;
                                continue;
                            };
                            rows[i] = Some(row);
                            let ready: Vec<_> = rows.iter().flatten().collect();
                            let partial = serde_json::json!({"previews":ready});
                            // Preserve the previous revision's photos while refreshing.
                            if this
                                .update_in(cx, |batch, w, cx| {
                                    let mut visible = partial.clone();
                                    if let Some(items) = visible["previews"].as_array_mut() {
                                        for old in
                                            batch.value["previews"].as_array().into_iter().flatten()
                                        {
                                            if !items.iter().any(|r| r["url"] == old["url"]) {
                                                items.push(old.clone());
                                            }
                                        }
                                    }
                                    visible["loading"] = true.into();
                                    batch.value = visible;
                                    cx.notify();
                                    w.refresh();
                                })
                                .is_err()
                            {
                                return;
                            }
                            result = Some(partial);
                        }
                        if failed {
                            result = None;
                        }
                    }
                    let _ = this.update_in(cx, |batch, w, cx| {
                        if let Some(value) = result {
                            batch.value = value;
                        } else {
                            if let Some(obj) = batch.value.as_object_mut() {
                                obj.remove("loading");
                            }
                            batch.value["unavailable"] = true.into();
                        }
                        batch.fetched = Some(Instant::now());
                        batch.loading = false;
                        cx.notify();
                        w.refresh();
                    });
                })
                .detach();
            });
        }
        if loading && value.is_object() {
            value["loading"] = true.into();
        }
        value
    }

    #[cfg(test)]
    pub(super) fn seed_for_test(&self, key: String, value: Value, loading: bool, cx: &mut App) {
        let slot = retain(
            &mut self.0.borrow_mut().metadata,
            &key,
            96,
            |_, _| true,
            cx,
            |cx| cx.new(|_| Batch::default()),
        );
        slot.update(cx, |batch, _| {
            batch.value = value;
            batch.revision = Some(0);
            batch.loading = loading;
            batch.fetched = Some(Instant::now());
        });
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::*;
    use serde_json::json;

    #[gpui::test]
    fn revisiting_a_tab_reuses_metadata_and_the_loaded_image_until_account_change(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let mut workspace = None;
        let gets = Rc::new(std::cell::Cell::new(0));
        let count = gets.clone();
        let handle=cx.open_window(size(px(1280.),px(920.)),|w,cx|{
            let view=cx.new(|cx|{
                let mut ws=Workspace::new(w,cx);
                ws.reference(false,w,cx);
                ws.area=sidebar::Area::Chats;
                let doc=&mut ws.pages[0];
                doc.space_id=None;
                let body="Florence Pugh is an actor.\n\nSources:\n1. [Profile](https://example.org/profile)";
                doc.page.messages[1].body=body.into();
                doc.items[1].body_md=body.into();
                doc.meta[1]["body_md"]=body.into();
                let (client,_)=crate::live::review_fixture_with_image_size(cx,640,480,move |path|{
                    let (_,query)=path.split_once('?').unwrap();
                    if query=="plan=true" {
                        count.set(count.get()+1);
                        return json!({"count":2,"previews":[]});
                    }
                    // A failed publisher must not erase the other photograph.
                    if query=="index=0" {return json!({"previews":[]});}
                    assert_eq!(query,"index=1");
                    json!({"previews":[{"url":"https://example.org/profile","title":"Florence Pugh","image_url":"/api/v1/link-previews/portrait/image"}]})
                });
                ws.client=Some(client);
                ws
            });
            workspace=Some(view.clone());
            gpui_component::Root::new(view,w,cx)
        });
        let view = workspace.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let cached = |ui: &mut VisualTestContext| {
            ui.read(|cx| {
                let cache = view.read(cx).media.previews.0.borrow();
                assert_eq!(cache.images.len(), 1);
                cache.images[0].1.read(cx).value.clone().ready().unwrap()
            })
        };
        let first = cached(&mut ui);
        let switch = |ui: &mut VisualTestContext, index| {
            ui.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    ws.nav.select(index);
                    cx.notify();
                })
            });
            ui.run_until_parked();
        };
        for _ in 0..2 {
            switch(&mut ui, 1);
            assert!(ui.debug_bounds("media-photo-0").is_none());
            switch(&mut ui, 0);
            assert!(ui.debug_bounds("media-photo-0").is_some());
            assert!(Arc::ptr_eq(&first, &cached(&mut ui)));
            assert_eq!(gets.get(), 1);
        }
        ui.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.account.epoch += 1;
                ws.media = Default::default();
                cx.notify();
            })
        });
        ui.run_until_parked();
        assert_eq!(gets.get(), 2);
        assert!(!Arc::ptr_eq(&first, &cached(&mut ui)));
    }

    #[test]
    fn fingerprints_match_resized_and_center_cropped_photos_but_skip_flat_tiles() {
        use vesper_client_chat::chat::photos::Seen;
        let mark = |frame: image::GrayImage, pixels| {
            let mut bytes = std::io::Cursor::new(vec![]);
            frame.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            Seen {
                source: format!("source-{pixels}"),
                pixels,
                hashes: fingerprints(bytes.get_ref()),
            }
        };
        let page = image::GrayImage::from_fn(900, 800, |x, y| {
            image::Luma([((x / 97 + y / 81) % 3 * 100) as u8])
        });
        let original = mark(page.clone(), 0);
        assert!(original.matches(&mark(image::imageops::thumbnail(&page, 450, 400), 1)));
        assert!(original.matches(&mark(
            image::imageops::crop_imm(&page, 40, 40, 820, 720).to_image(),
            2
        )));
        assert!(mark(image::GrayImage::new(300, 300), 3).hashes.is_empty());
    }
}
