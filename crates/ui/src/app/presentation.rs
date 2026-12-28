//! Route cache results to panes. GPU handles never enter the decode pipeline.
use super::{LumaViewApp, RenderedPhoto, build_active_overlay, frame_to_render_image};
use gpui::{AppContext, Context, RenderImage};
use lumaview_cache::{CacheEvent, ResolutionTier};
use lumaview_codec::{DecodedFrame, transform::apply_transform_bgra};
use lumaview_core::state::TransformState;
use std::{
    path::PathBuf,
    sync::{Arc, Weak},
};

pub(super) struct Texture {
    source: Weak<DecodedFrame>,
    pub image: Arc<RenderImage>,
}
impl LumaViewApp {
    fn make_photo(
        &mut self,
        index: usize,
        generation: u64,
        path: PathBuf,
        frame: Arc<DecodedFrame>,
        transform: TransformState,
    ) -> RenderedPhoto {
        let display_frame = if transform.is_identity() {
            Arc::clone(&frame)
        } else {
            Arc::new(apply_transform_bgra(&frame, transform))
        };
        // Index alone cannot distinguish layers, rescans or edited pixels.
        let source = Arc::downgrade(&display_frame);
        let render_image =
            if let Some(hit) = self.vram.get(index).filter(|t| t.source.ptr_eq(&source)) {
                Arc::clone(&hit.image)
            } else {
                let image = frame_to_render_image(&display_frame);
                self.vram.insert(
                    index,
                    Texture {
                        source,
                        image: Arc::clone(&image),
                    },
                );
                image
            };
        RenderedPhoto {
            generation,
            path,
            raw_frame: frame,
            display_frame,
            render_image,
            overlay_image: None,
            transform,
        }
    }
    pub(super) fn rebuild_photo(&mut self, left: bool, tr: TransformState, cx: &mut Context<Self>) {
        let Some(photo) = (if left {
            &self.compare_left_photo
        } else {
            &self.current_photo
        }) else {
            return;
        };
        let index = if left {
            let Some(cmp) = self.state.compare else {
                return;
            };
            cmp.left_index
        } else {
            self.state.current_index
        };
        let next = self.make_photo(
            index,
            photo.generation,
            photo.path.clone(),
            Arc::clone(&photo.raw_frame),
            tr,
        );
        let old = if left {
            self.compare_left_photo.replace(next)
        } else {
            self.current_photo.replace(next)
        };
        self.retire_photo(old);
        self.refresh_overlay(left, cx);
    }

    pub(super) fn refresh_overlay(&mut self, left: bool, cx: &mut Context<Self>) {
        let Some(photo) = (if left {
            &mut self.compare_left_photo
        } else {
            &mut self.current_photo
        }) else {
            return;
        };
        self.retired_images.retire_opt(photo.overlay_image.take());
        let (peaking, clipping) = (self.focus_peaking, self.clipping_warning);
        if !peaking && !clipping {
            return;
        }
        let source = Arc::downgrade(&photo.display_frame);
        let job = cx.background_spawn(async move {
            let frame = source.upgrade()?;
            let image = build_active_overlay(&frame, peaking, clipping)?;
            Some((source, image))
        });
        cx.spawn(async move |this, cx| {
            let Some((source, image)) = job.await else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                if (app.focus_peaking, app.clipping_warning) != (peaking, clipping) {
                    return;
                }
                // Follow the source across pane swaps without cancelling the other pane.
                for photo in [&mut app.current_photo, &mut app.compare_left_photo]
                    .into_iter()
                    .flatten()
                {
                    if source.ptr_eq(&Arc::downgrade(&photo.display_frame)) {
                        app.retired_images
                            .retire_opt(photo.overlay_image.replace(image));
                        cx.notify();
                        break;
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn drain_cache_events(&mut self, cx: &mut Context<Self>) -> bool {
        let mut dirty = false;
        for ev in self.cache.poll_ready_events() {
            match ev {
                CacheEvent::DisplayReady {
                    index,
                    generation,
                    path,
                    tier,
                    frame,
                    ..
                } => {
                    if generation != self.state.generation {
                        continue;
                    }
                    let is_current = index == self.state.current_index
                        && self.state.current_path() == Some(path.as_path());
                    let is_left = self
                        .state
                        .compare
                        .is_some_and(|cmp| cmp.left_index == index)
                        && self.compare_left_path() == Some(path.as_path());
                    if !is_current && !is_left {
                        continue;
                    }
                    if tier == ResolutionTier::FullRes {
                        if is_current && self.accepts_full_res(generation, &path) {
                            self.full_res_frame = Some(frame);
                            dirty = true;
                        }
                        continue;
                    }

                    if !is_current && self.compare_left_photo.is_some() {
                        continue;
                    }
                    let tr = self
                        .per_photo_transforms
                        .get(&path)
                        .copied()
                        .unwrap_or_default();
                    let photo = self.make_photo(index, generation, path, frame, tr);
                    let old = if is_current {
                        self.state.transform = tr;
                        self.current_photo.replace(photo)
                    } else {
                        self.compare_left_photo.replace(photo)
                    };
                    self.retire_photo(old);
                    self.refresh_overlay(!is_current, cx);
                    dirty = true;
                    if is_current {
                        self.pending_nav_since = None;
                        self.last_decode_error = None;
                        if self.zoom_fit_mode {
                            let fit = self.compute_fit_zoom();
                            self.zoom_spring.snap_to(fit);
                        }
                        if !self.startup_logged {
                            self.startup_logged = true;
                            log::info!(
                                "First photo ready in {}ms",
                                self.started_at.elapsed().as_millis()
                            );
                        }
                    }
                }
                CacheEvent::ThumbnailInvalidated { path } => {
                    if self.state.current_path() == Some(path.as_path()) {
                        self.current_metadata = None;
                    }
                    if self.compare_left_path() == Some(path.as_path()) {
                        self.compare_left_metadata = None;
                    }
                    self.retired_images
                        .retire_opt(self.thumb_images.remove(&path));
                    dirty = true;
                }
                CacheEvent::ThumbnailReady { path, .. } => {
                    let evicted = self.thumb_images.remove(&path);
                    self.retired_images.retire_opt(evicted);
                    dirty = true;
                }
                CacheEvent::MetadataReady { path, analysis } => {
                    if self.state.current_path() == Some(path.as_path()) {
                        self.current_metadata = Some(analysis);
                        dirty = true;
                    } else if self.compare_left_path() == Some(path.as_path()) {
                        self.compare_left_metadata = Some(analysis);
                        dirty = true;
                    }
                }
                CacheEvent::DecodeFailed {
                    index,
                    generation,
                    path,
                    tier,
                    error,
                    missing_hevc_codec,
                    ..
                } => {
                    if generation == self.state.generation
                        && index == self.state.current_index
                        && self.state.current_path() == Some(path.as_path())
                    {
                        if tier == ResolutionTier::FullRes {
                            if self.accepts_full_res(generation, &path) {
                                self.full_res_requested_for = None;
                                self.show_toast("原图解码失败，已保留预览图", None, cx);
                            }
                            continue;
                        }
                        self.pending_nav_since = None;
                        self.last_decode_error = Some((error, missing_hevc_codec));
                        dirty = true;
                    }
                }
            }
        }

        dirty
    }
}
