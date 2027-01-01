//! Route cache results to panes. GPU handles never enter the decode pipeline.
use super::{LumaViewApp, RenderedPhoto, build_active_overlay, frame_to_render_image};
use gpui::{AppContext, Context, RenderImage};
use lumaview_adjust::{AdjustmentFingerprint, RenderQuality, apply_adjustments};
use lumaview_cache::{CacheEvent, CacheKey, ResolutionTier};
use lumaview_codec::{DecodedFrame, transform::apply_transform_bgra};
use lumaview_core::formats::{FormatKind, classify_path};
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
    pub(super) fn reset_loading_preview(&mut self) {
        self.retired_images.retire_opt(self.loading_preview.take());
        self.loading_visible = false;
    }

    /// Synchronously consume an L2 cache hit on Frame 0; if the HD frame is still decoding,
    /// immediately attach THIS photo's thumbnail (layer -> paired primary -> filmstrip GPU atlas)
    /// so the user NEVER sees a black frame or the previous photo.
    pub(super) fn sync_active_frame_or_preview(&mut self, cx: &mut Context<Self>) {
        self.drain_cache_events(cx);
        if self.current_photo.is_none() && self.pending_nav_since.is_some() {
            let _ = self.try_attach_loading_preview();
        }
    }

    pub(super) fn try_attach_loading_preview(&mut self) -> bool {
        if self.loading_preview.is_some() {
            return false;
        }
        let Some(entry) = self.state.current_entry() else {
            return false;
        };
        let layer_path = entry.path_for_layer(self.state.active_layer).to_path_buf();
        let primary_path = entry.primary_path().to_path_buf();
        let tr = self.state.transform;

        let thumb_frame = self.cache.get_thumbnail(&layer_path).or_else(|| {
            if primary_path != layer_path {
                self.cache.get_thumbnail(&primary_path)
            } else {
                None
            }
        });

        let texture = if let Some(frame) = thumb_frame {
            if self.smoke_exit_ms.is_some()
                && let Some(start) = self.pending_nav_since
            {
                eprintln!(
                    "LUMAVIEW_PREVIEW_READY elapsed_ms={} width={} height={}",
                    start.elapsed().as_millis(),
                    frame.width,
                    frame.height
                );
            }
            Some(if tr.is_identity() {
                frame_to_render_image(&frame)
            } else {
                frame_to_render_image(&apply_transform_bgra(&frame, tr))
            })
        } else if tr.is_identity() {
            // Instant zero-copy fallback to the filmstrip GPU texture already uploaded for this shot.
            self.thumb_images
                .get(&layer_path)
                .or_else(|| self.thumb_images.get(&primary_path))
                .cloned()
        } else {
            None
        };

        if let Some(tex) = texture {
            self.loading_preview = Some(tex);
            self.loading_visible = true;
            return true;
        }
        false
    }

    // Called after draining the cache queue. Immediately attaches THIS photo's thumbnail as soon
    // as it becomes available (0ms delay — never shows a black screen or the previous photo).
    pub(super) fn update_loading_preview(&mut self, changed: bool) -> bool {
        let Some(start) = self.pending_nav_since else {
            return false;
        };
        if self.current_photo.is_some() {
            return false;
        }
        let mut updated = false;
        if self.loading_preview.is_none() && (changed || !self.loading_visible) {
            updated |= self.try_attach_loading_preview();
        }
        if !self.loading_visible
            && should_show_loading_badge(
                start.elapsed().as_millis(),
                self.loading_preview.is_some(),
            )
        {
            self.loading_visible = true;
            updated = true;
        }
        updated
    }

    pub(super) fn make_photo(
        &mut self,
        index: usize,
        generation: u64,
        path: PathBuf,
        frame: Arc<DecodedFrame>,
        transform: TransformState,
    ) -> RenderedPhoto {
        let mut display_frame = if transform.is_identity() {
            Arc::clone(&frame)
        } else {
            Arc::new(apply_transform_bgra(&frame, transform))
        };
        // Reapply persisted non-destructive edits only for image frames that actually have
        // a saved sidecar record (zero overhead on unedited browsing). Reuse L2 adjusted cache
        // when present to keep re-visiting edited photos instantaneous.
        if classify_path(&path).is_none_or(|info| info.kind != FormatKind::Video)
            && let Some(entry) = self.state.entries.get(index)
        {
            let layer = self.state.active_layer;
            let version = entry.version_for_layer(layer);
            if let Ok(Some(params)) =
                self.cache
                    .get_adjustment_params(&path, version.size_bytes, version.mtime_secs)
                && !params.is_identity()
            {
                let fp = params.fingerprint();
                let key = CacheKey::new(
                    path.clone(),
                    version.mtime_secs,
                    version.size_bytes,
                    ResolutionTier::from_edge(display_frame.width.max(display_frame.height)),
                    layer == lumaview_core::scanner::ActiveLayer::RawTrueSensor,
                )
                .with_adjustment(fp);
                if transform.is_identity()
                    && let Some(hit) = self.cache.get_adjusted_frame(&key)
                {
                    display_frame = hit;
                } else if let Ok(adjusted) =
                    apply_adjustments(&display_frame, &params, RenderQuality::Preview, None)
                {
                    let arc = Arc::new(adjusted);
                    if transform.is_identity() {
                        self.cache.put_adjusted_frame(key, Arc::clone(&arc));
                    }
                    display_frame = arc;
                }
            }
        }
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
        let has_alpha = matches!(display_frame.source, lumaview_codec::DecodeSource::Raster)
            && !path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg") || e.eq_ignore_ascii_case("bmp"))
            && display_frame
                .bgra_pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[3] != 255);
        RenderedPhoto {
            generation,
            path,
            raw_frame: frame,
            display_frame,
            render_image,
            overlay_image: None,
            transform,
            has_alpha,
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
            self.adjust_drag_proxy = None;
            let frame_for_hist = Arc::clone(&next.display_frame);
            let replaced = self.current_photo.replace(next);
            self.refresh_live_histogram(frame_for_hist, cx);
            replaced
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
                        let matches_pending_adj = self.pending_full_adjustment.as_ref().is_some_and(
                            |p| p.viewer_generation == generation && p.path == path,
                        );
                        if is_current && (self.accepts_full_res(generation, &path) || matches_pending_adj) {
                            self.full_res_source_frame =
                                Some((generation, path.clone(), Arc::clone(&frame)));
                            if let Some(pending) = self.pending_full_adjustment.take() {
                                if pending.viewer_generation == generation && pending.path == path {
                                    self.spawn_full_adjustment_render(
                                        generation,
                                        path.clone(),
                                        pending.request,
                                        frame,
                                        pending.show_toast,
                                        cx,
                                    );
                                } else {
                                    self.pending_full_adjustment = Some(pending);
                                }
                            } else if !self.adjustment.params().is_identity() {
                                // User zoomed into a previously adjusted photo: upgrade full-res
                                // tiles in the background using the persisted adjustments.
                                let request = self.adjustment.begin_full();
                                self.spawn_full_adjustment_render(
                                    generation,
                                    path.clone(),
                                    request,
                                    frame,
                                    false,
                                    cx,
                                );
                            } else {
                                self.full_res_frame = Some(frame);
                                self.full_res_adjusted_fp = Some(AdjustmentFingerprint::IDENTITY);
                                self.retire_zoom_tiles();
                            }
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
                        self.adjust_drag_proxy = None;
                        let frame_for_hist = Arc::clone(&photo.display_frame);
                        let replaced = self.current_photo.replace(photo);
                        self.refresh_live_histogram(frame_for_hist, cx);
                        if self.adjust_presence.is_open() {
                            self.refresh_film_gallery_for_current_photo(cx);
                        }
                        replaced
                    } else {
                        self.compare_left_photo.replace(photo)
                    };
                    self.retire_photo(old);
                    self.refresh_overlay(!is_current, cx);
                    dirty = true;
                    if is_current {
                        if self.smoke_exit_ms.is_some()
                            && let Some(start) = self.pending_nav_since
                        {
                            eprintln!(
                                "LUMAVIEW_DISPLAY_READY elapsed_ms={}",
                                start.elapsed().as_millis()
                            );
                        }
                        self.reset_loading_preview();
                        self.pending_nav_since = None;
                        self.last_decode_error = None;
                        if self.zoom_fit_mode && !self.zoom_fit_animating {
                            let fit = self.compute_fit_zoom();
                            self.snap_zoom_to(fit);
                        } else if self.state.compare.is_some() {
                            self.clamp_current_pan();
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
                        self.reset_loading_preview();
                        self.current_metadata = None;
                    }
                    if self.compare_left_path() == Some(path.as_path()) {
                        self.compare_left_metadata = None;
                    }
                    self.retired_images
                        .retire_opt(self.thumb_images.remove(&path));
                    self.retired_images
                        .retire_opt(self.gallery.thumbs.remove(&path));
                    self.gallery.failed_thumbs.remove(&path);
                    dirty = true;
                }
                CacheEvent::ThumbnailReady { path, .. } => {
                    let evicted = self.thumb_images.remove(&path);
                    self.retired_images.retire_opt(evicted);
                    if self.current_photo.is_none()
                        && self
                            .state
                            .current_entry()
                            .is_some_and(|e| e.matches_path(&path))
                    {
                        self.try_attach_loading_preview();
                    }
                    dirty = true;
                }
                CacheEvent::GalleryThumbnailReady { path, tier, frame } => {
                    self.gallery.failed_thumbs.remove(&path);
                    if frame.orig_width > 0 && frame.orig_height > 0 {
                        self.gallery
                            .orig_dims
                            .insert(path.clone(), (frame.orig_width, frame.orig_height));
                    }
                    let ar = if frame.orig_height > 0 {
                        (frame.orig_width as f32 / frame.orig_height as f32).clamp(0.25, 4.0)
                    } else {
                        (frame.width.max(1) as f32 / frame.height.max(1) as f32).clamp(0.25, 4.0)
                    };
                    let prev_ar = self.gallery.aspect_ratios.insert(path.clone(), ar);
                    if prev_ar.is_none_or(|old| (old - ar).abs() > 0.02) {
                        self.gallery.aspect_version = self.gallery.aspect_version.wrapping_add(1);
                    }
                    let should_upload = self
                        .gallery
                        .thumbs
                        .get(&path)
                        .is_none_or(|(existing_tier, _)| tier >= existing_tier);
                    if should_upload {
                        let image = frame_to_render_image(&frame);
                        let bytes = frame.bgra_pixels.len();
                        for evicted in self.gallery.thumbs.insert(path, tier, image, bytes) {
                            self.retired_images.retire(evicted);
                        }
                    }
                    dirty = true;
                }
                CacheEvent::GalleryThumbnailFailed { path } => {
                    self.gallery.failed_thumbs.insert(path);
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
                        log::warn!("DecodeFailed (tier={tier:?}): {error}");
                        if tier == ResolutionTier::FullRes {
                            if self.accepts_full_res(generation, &path) {
                                self.full_res_requested_for = None;
                                self.pending_full_adjustment = None;
                                self.adjustment.set_rendering_full(false);
                                self.show_toast("原图解码失败，已保留预览图", None, cx);
                            }
                            continue;
                        }
                        self.reset_loading_preview();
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

fn should_show_loading_badge(elapsed_ms: u128, preview_ready: bool) -> bool {
    preview_ready || elapsed_ms >= 25
}

#[cfg(test)]
mod tests {
    use super::should_show_loading_badge;
    #[test]
    fn thumbnail_preview_renders_immediately_at_zero_ms_without_delay() {
        // When THIS photo's thumbnail is ready, render it immediately at 0ms (zero black screen).
        assert!(should_show_loading_badge(0, true));
        // When even the thumbnail is still decoding, show a crisp card after 25ms instead of black void.
        assert!(!should_show_loading_badge(15, false));
        assert!(should_show_loading_badge(25, false));
    }
}
