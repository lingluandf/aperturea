# LumaView NPU Pro 4-Pillar Plan A Architecture & Optimization Plan

**Approved Strategy:** Plan A (Light/Heavy Split Scheduling) with aggressive latency compression, algorithm upgrades, and zero-contention runtime architecture.

## 1. Verified Hardware Models (MIT / Apache-2.0, 0 MB Bundled in Exe)

| Pillar | Model | License | Size | NPU 4000 | DirectML GPU |
| :--- | :--- | :--- | ---: | ---: | ---: |
| 1. 3D Depth Relight + Optical Lens Blur | `depth_anything_v2_small_fp16.onnx` (`518×518`) | Apache-2.0 | 47.3 MB | **46 ms** | 86 ms |
| 2a. Neural Low-Light / Backlit Illumination | `retinexformer.onnx` (`512×512` guided gain) | Apache-2.0 | 6.5 MB | **242 ms** | 504 ms |
| 2b. NPU 8-Candidate Aesthetic Closed-Loop | `nima_mobilenetv2.onnx` (`8×224×224`) | MIT | 8.5 MB | **3 ms** | 13 ms |
| 3. Hair-Level Subject Matting | `modnet_fp16.onnx` (`512×512`) + Depth fusion | Apache-2.0 | 12.4 MB | **60 ms** | 30 ms |
| 4. Seamless Full-Res Tiled AI Denoise | `drunet_color.onnx` (`512×512` Hann overlap) | MIT | 124.5 MB | **114 ms/tile** | 528 ms/tile |

## 2. Core Latency & Architecture Optimizations
1. **Lock-Free ORT Session Dispatch (`crates/platform-win/src/npu_ort.rs`)**:
   - Immutable `OrtCore` + `RwLock<HashMap<String, Arc<CachedSession>>>` + separate compile mutex -> zero head-of-line blocking across models; per-session guard only for DirectML EP thread safety.
   - OpenVINO `PERFORMANCE_HINT=LATENCY` + persistent `.blob` cache + warmup pre-compilation after download.
   - Fix `CpuOnly` FP16 crash (`ORT_ENABLE_BASIC` instead of `ORT_ENABLE_ALL`).
2. **Single-Pass Shared 518px Downsample (`crates/ui/src/film_bridge.rs`)**:
   - Downsample source photo ONCE to 518px (~2ms) before deriving all 256/512/518 model tensors (eliminates 6 redundant full-res scans).
   - Smart Retinexformer gating: auto-run on dark/backlit/low-contrast shots; skip on bright daylight (`0ms`) and lazily compute on-demand if user drags `AI 暗光重构` > 0.
3. **Zero-Halo / Full-Resolution Preserving Algorithms (`crates/adjust/`)**:
   - `depth_fx.rs`: Edge-aware joint-bilateral refined 3D depth map, perceptual linear OkLab-safe 3D relighting, and layered Circle-of-Confusion optical bokeh with foreground occlusion guard & specular bloom.
   - `neural_fx.rs`: Retinexformer edge-preserving guided illumination ratio upsampling (100% full-res sharpness retained), 8-candidate NIMA batch aesthetic selector with physical highlight/skin guard, and fast MAD high-ISO noise estimator.
   - `denoise_fx.rs`: Reflect-padded `512×512` (`32px` overlap, `448px` stride) raised-cosine (Hann) feathered tiled DRUNet runner with cooperative `CancelToken` and tile progress callback.
4. **Plan-A UI Restraint (`crates/ui/`)**:
   - `精调` adds one collapsed-by-default section `✦ AI 空间与降噪` (never pushes `光影` off the first screen).
   - Denoised preview frame cached by `(generation, path, quantized_sigma)` so subsequent color/film slider drags stay 0ms instant; full-res `保存副本` automatically runs full-res tiled DRUNet before grading.
   - Settings Tab 5 shows compact 2-tier packs (`基础感知包 4/4` + `NPU Pro 视觉专业包 5/5`) without clipping bottom actions.
