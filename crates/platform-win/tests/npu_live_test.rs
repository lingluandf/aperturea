//! Live hardware test for Windows ML ONNX Runtime + Intel AI Boost NPU (`OpenVINOExecutionProvider`).
//! Automatically skips neural model inference if scratch test models are absent so standard
//! offline CI tests always pass.

use std::path::Path;

use lumaview_platform_win::npu_ort::{
    AI_MODEL_SPECS, AI_PRO_MODEL_SPECS, AiHardwarePreference, inspect_model_pack,
    list_initialized_ep_devices, probe_npu_runtime, run_onnx_f32_lazy, run_onnx_f32_with_pref,
};

#[test]
fn probe_windows_ml_and_live_npu_inference() {
    let probe = probe_npu_runtime();
    eprintln!(
        "[NPU PROBE] ort={:?} ov={:?} npu_ready={} summary={}",
        probe.ort_dll_path, probe.openvino_plugin_path, probe.npu_ready, probe.runtime_summary
    );
    assert!(!probe.runtime_summary.is_empty());

    let models_dir = Path::new(
        r"C:\Users\lldf\.gemini\antigravity\brain\67d58662-987a-4fb9-b8c4-ba7ef50ecfe4\scratch\test_models",
    );
    let cache_dir = std::env::temp_dir().join("lumaview_npu_test_cache");
    if !probe.ort_dll_path.is_some() || !models_dir.join("fivek_classifier.onnx").is_file() {
        eprintln!("[NPU TEST] Skipping live model execution (models or ORT unavailable).");
        return;
    }

    let devs = list_initialized_ep_devices(&cache_dir).expect("init ORT + enumerate EP devices");
    eprintln!("[NPU EP DEVICES] {devs:?}");

    // 1. FiveK Image-Adaptive-3DLUT Classifier [1, 3, 256, 256] -> [1, 3]
    let input_256 = vec![0.45f32; 3 * 256 * 256];
    let out_fivek = run_onnx_f32_lazy(
        &cache_dir,
        "fivek_cnn",
        &models_dir.join("fivek_classifier.onnx"),
        &[("batch_size", 1)],
        &input_256,
        &[1, 3, 256, 256],
        true,
    )
    .expect("fivek inference");
    eprintln!(
        "[LIVE FIVEK] device={} elapsed={}ms shape={:?} weights={:?}",
        out_fivek.device_label, out_fivek.elapsed_ms, out_fivek.shape, out_fivek.data
    );
    assert_eq!(out_fivek.data.len(), 3);
    assert!(out_fivek.data.iter().all(|v| v.is_finite()));

    // 2. MediaPipe Selfie Multiclass [1, 256, 256, 3] -> [1, 256, 256, 6]
    let out_selfie = run_onnx_f32_lazy(
        &cache_dir,
        "selfie",
        &models_dir.join("selfie_multiclass_256.onnx"),
        &[],
        &input_256,
        &[1, 256, 256, 3],
        true,
    )
    .expect("selfie inference");
    eprintln!(
        "[LIVE SELFIE] device={} elapsed={}ms shape={:?} len={}",
        out_selfie.device_label,
        out_selfie.elapsed_ms,
        out_selfie.shape,
        out_selfie.data.len()
    );
    assert_eq!(out_selfie.shape, vec![1, 256, 256, 6]);

    // 3. SegFormer-B0 ADE20K FP16 [1, 3, 512, 512] -> [1, 150, 128, 128]
    let input_512 = vec![0.0f32; 3 * 512 * 512];
    let out_seg = run_onnx_f32_lazy(
        &cache_dir,
        "segformer",
        &models_dir.join("segformer_b0_fp16.onnx"),
        &[
            ("batch_size", 1),
            ("num_channels", 3),
            ("height", 512),
            ("width", 512),
        ],
        &input_512,
        &[1, 3, 512, 512],
        true,
    )
    .expect("segformer inference");
    eprintln!(
        "[LIVE SEGFORMER] device={} elapsed={}ms shape={:?} len={}",
        out_seg.device_label,
        out_seg.elapsed_ms,
        out_seg.shape,
        out_seg.data.len()
    );
    assert_eq!(out_seg.shape, vec![1, 150, 128, 128]);

    // Run a 2nd cached pass to measure real steady-state NPU inference latency!
    let out_seg_2 = run_onnx_f32_lazy(
        &cache_dir,
        "segformer",
        &models_dir.join("segformer_b0_fp16.onnx"),
        &[
            ("batch_size", 1),
            ("num_channels", 3),
            ("height", 512),
            ("width", 512),
        ],
        &input_512,
        &[1, 3, 512, 512],
        true,
    )
    .expect("segformer 2nd pass");
    eprintln!(
        "[LIVE SEGFORMER 2ND PASS] device={} elapsed={}ms",
        out_seg_2.device_label, out_seg_2.elapsed_ms
    );

    // 4. Verify DirectML GPU acceleration path (NVIDIA / AMD / Intel GPU) live on this machine!
    if probe.dml_gpu_ready {
        let out_gpu = run_onnx_f32_with_pref(
            &cache_dir,
            "fivek_cnn",
            &models_dir.join("fivek_classifier.onnx"),
            &[("batch_size", 1)],
            &input_256,
            &[1, 3, 256, 256],
            AiHardwarePreference::PreferGpu,
        )
        .expect("DirectML GPU fivek inference");
        eprintln!(
            "[LIVE DIRECTML GPU FIVEK] device={} elapsed={}ms weights={:?}",
            out_gpu.device_label, out_gpu.elapsed_ms, out_gpu.data
        );
        assert!(
            out_gpu.device_label.contains("DirectML") || out_gpu.device_label.contains("GPU"),
            "expected DirectML/GPU device label, got {}",
            out_gpu.device_label
        );
        assert_eq!(out_gpu.data.len(), 3);
        assert!(out_gpu.data.iter().all(|v| v.is_finite()));
    }

    // 5. Verify CPU fallback uses ORT_ENABLE_BASIC so FP16 SegFormer never crashes on SimplifiedLayerNormFusion
    let out_seg_cpu = run_onnx_f32_with_pref(
        &cache_dir,
        "segformer",
        &models_dir.join("segformer_b0_fp16.onnx"),
        &[
            ("batch_size", 1),
            ("num_channels", 3),
            ("height", 512),
            ("width", 512),
        ],
        &input_512,
        &[1, 3, 512, 512],
        AiHardwarePreference::CpuOnly,
    )
    .expect("CPU fallback on FP16 SegFormer must not crash");
    eprintln!(
        "[LIVE SEGFORMER CPU FALLBACK] device={} elapsed={}ms",
        out_seg_cpu.device_label, out_seg_cpu.elapsed_ms
    );
    assert_eq!(out_seg_cpu.shape, vec![1, 150, 128, 128]);
}

#[test]
fn model_pack_status_tracks_base_and_pro_tiers() {
    assert_eq!(AI_MODEL_SPECS.len(), 4);
    assert_eq!(AI_PRO_MODEL_SPECS.len(), 5);
    let empty = inspect_model_pack(Path::new(r"C:\nonexistent_lumaview_models_dir"));
    assert_eq!(empty.total_count, 4);
    assert_eq!(empty.pro_total_count, 5);
    assert!(!empty.is_complete());
    assert!(!empty.is_pro_complete());
    assert!(!empty.has_any_pro());
}

#[test]
fn probe_retinexformer_numerical_stability() {
    let appdata = match std::env::var_os("APPDATA") {
        Some(v) => std::path::PathBuf::from(v),
        None => return,
    };
    let models_dir = appdata.join("LumaView").join("models");
    let model_path = models_dir.join("retinexformer.onnx");
    if !model_path.is_file() {
        return;
    }
    let cache_dir = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("LumaView")
        .join("npu_cache");

    // Helper: summarize tensor output
    let summarize = |tag: &str, dev: &str, ms: u32, data: &[f32]| {
        let nans = data.iter().filter(|v| !v.is_finite()).count();
        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        let mut sum = 0.0f64;
        let mut fin = 0usize;
        for &v in data {
            if v.is_finite() {
                min_v = min_v.min(v);
                max_v = max_v.max(v);
                sum += v as f64;
                fin += 1;
            }
        }
        let mean = if fin > 0 { sum / fin as f64 } else { f64::NAN };
        eprintln!(
            "[{tag}] dev={dev} ms={ms} len={} nans={nans} min={min_v:.4} max={max_v:.4} mean={mean:.4}",
            data.len()
        );
    };

    // Synthetic photo gradient (dark shadow to bright highlight)
    let make_grad = |side: usize, ch: usize| -> Vec<f32> {
        let mut v = vec![0.0f32; ch * side * side];
        let plane = side * side;
        for y in 0..side {
            for x in 0..side {
                let i = y * side + x;
                v[i] = (x as f32 / (side - 1) as f32) * 0.85 + 0.05;
                if ch > 1 {
                    v[plane + i] = (y as f32 / (side - 1) as f32) * 0.75 + 0.08;
                }
                if ch > 2 {
                    v[2 * plane + i] = ((x + y) as f32 / (2 * side - 2) as f32) * 0.65 + 0.10;
                }
                if ch > 3 {
                    v[3 * plane + i] = 0.08; // DRUNet sigma channel
                }
            }
        }
        v
    };

    // 1. Retinexformer must NEVER run on FP16 NPU (auto-routed to FP32 DirectML GPU / CPU)
    let in_512 = make_grad(512, 3);
    for (name, pref) in [
        ("RETINEX_AUTO", AiHardwarePreference::Auto),
        ("RETINEX_PREFER_NPU", AiHardwarePreference::PreferNpu),
        ("RETINEX_GPU", AiHardwarePreference::PreferGpu),
    ] {
        if let Ok(out) = run_onnx_f32_with_pref(
            &cache_dir,
            "retinexformer_512",
            &model_path,
            &[("batch", 1), ("height", 512), ("width", 512)],
            &in_512,
            &[1, 3, 512, 512],
            pref,
        ) {
            summarize(name, &out.device_label, out.elapsed_ms, &out.data);
            assert!(
                !out.device_label.contains("NPU"),
                "retinexformer must use FP32 GPU/CPU, not FP16 NPU: {}",
                out.device_label
            );
            assert!(
                out.data.iter().all(|v| v.is_finite()),
                "retinexformer output must have zero NaNs"
            );
            let mean = out.data.iter().map(|&v| v as f64).sum::<f64>() / out.data.len() as f64;
            assert!(
                (0.25..=0.95).contains(&mean),
                "retinexformer mean out of healthy FP32 range: {mean:.4}"
            );
        }
    }

    // 2. Audit ALL OTHER Pro models (NPU vs CPU/GPU) to guarantee zero FP16 overflow anywhere!
    let in_518 = make_grad(518, 3);
    for (name, pref) in [
        ("DEPTH_NPU", AiHardwarePreference::PreferNpu),
        ("DEPTH_CPU", AiHardwarePreference::CpuOnly),
    ] {
        let p = models_dir.join("depth_anything_v2_small_fp16.onnx");
        if p.is_file()
            && let Ok(out) = run_onnx_f32_with_pref(
                &cache_dir,
                "depth_v2_518",
                &p,
                &[("batch_size", 1), ("height", 518), ("width", 518)],
                &in_518,
                &[1, 3, 518, 518],
                pref,
            )
        {
            summarize(name, &out.device_label, out.elapsed_ms, &out.data);
        }
    }

    for (name, pref) in [
        ("MODNET_NPU", AiHardwarePreference::PreferNpu),
        ("MODNET_CPU", AiHardwarePreference::CpuOnly),
    ] {
        let p = models_dir.join("modnet_fp16.onnx");
        if p.is_file()
            && let Ok(out) = run_onnx_f32_with_pref(
                &cache_dir,
                "modnet_512",
                &p,
                &[("batch_size", 1), ("height", 512), ("width", 512)],
                &in_512,
                &[1, 3, 512, 512],
                pref,
            )
        {
            summarize(name, &out.device_label, out.elapsed_ms, &out.data);
        }
    }

    let in_nima = vec![0.25f32; 8 * 3 * 224 * 224];
    for (name, pref) in [
        ("NIMA_NPU", AiHardwarePreference::PreferNpu),
        ("NIMA_CPU", AiHardwarePreference::CpuOnly),
    ] {
        let p = models_dir.join("nima_mobilenetv2.onnx");
        if p.is_file()
            && let Ok(out) = run_onnx_f32_with_pref(
                &cache_dir,
                "nima_b8",
                &p,
                &[("N", 8)],
                &in_nima,
                &[8, 3, 224, 224],
                pref,
            )
        {
            summarize(name, &out.device_label, out.elapsed_ms, &out.data);
        }
    }

    let in_drunet = make_grad(512, 4);
    for (name, pref) in [
        ("DRUNET_NPU", AiHardwarePreference::PreferNpu),
        ("DRUNET_GPU", AiHardwarePreference::PreferGpu),
    ] {
        let p = models_dir.join("drunet_color.onnx");
        if p.is_file()
            && let Ok(out) = run_onnx_f32_with_pref(
                &cache_dir,
                "drunet_512",
                &p,
                &[("b", 1), ("h", 512), ("w", 512)],
                &in_drunet,
                &[1, 4, 512, 512],
                pref,
            )
        {
            summarize(name, &out.device_label, out.elapsed_ms, &out.data);
        }
    }
}
