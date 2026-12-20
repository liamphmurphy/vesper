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
    failed: Option<Instant>,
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

impl PreviewCache {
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
                            let _ = this.update_in(cx, |photo: &mut Photo, w, cx| {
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
                            failed: None,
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
        let slot = w.use_keyed_state(key.clone(), cx, |_, cx| {
            retain(
                &mut cache.0.borrow_mut().metadata,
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
        let value = batch.value.clone();
        if !batch.loading
            && (batch.revision != Some(revision)
                || batch.fetched.is_some_and(|t| t.elapsed() >= ttl))
        {
            state.update(cx, |batch, cx| {
                batch.loading = true;
                batch.revision = Some(revision);
                let rx = client.request(Method::GET, path, None);
                cx.spawn_in(w, async move |this, cx| {
                    let result = rx.recv().await.ok().and_then(Result::ok);
                    let _ = this.update_in(cx, |batch, w, cx| {
                        if let Some(value) = result {
                            batch.value = value;
                        } else if batch.value.is_null() {
                            batch.value = serde_json::json!({"unavailable":true});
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
        Some(value)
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
                    assert_eq!(path,"/api/v1/chat-messages/reply/link-previews");
                    count.set(count.get()+1);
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
}
