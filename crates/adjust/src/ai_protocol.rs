//! OpenAI-compatible Vision LLM request builder, privacy-safe proxy JPEG + Base64 encoder,
//! objective image telemetry grounding, robust JSON response parser, and deterministic
//! `CandidateVerifier` safety guardrail (inspired by LookLift's `verifier.py`).

use std::io::Cursor;

use lumaview_codec::DecodedFrame;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::adaptive_lut::extract_content_features;
use crate::ai_prompt::COLORIST_SYSTEM_PROMPT;
use crate::color::luma_rec709;
use crate::{
    AdjustError, AdjustmentParams, AutoContext, CurvePoint, HslBand, RenderQuality,
    SplitToningParams, ToneCurveParams, apply_adjustments, auto_adjust, downsample_frame_for_drag,
};

#[derive(Clone, Debug, Serialize)]
pub struct ImageTelemetry {
    pub orig_width: u32,
    pub orig_height: u32,
    pub is_raw_source: bool,
    pub scene_class: String,
    pub luma_percentiles: [f32; 5], // [p01, p05, p50, p95, p99]
    pub highlight_clip_ratio: f32,
    pub shadow_clip_ratio: f32,
    pub haze_score: f32,
    pub dynamic_range_stops: f32,
    pub skin_ratio: f32,
    pub sky_ratio: f32,
    pub foliage_ratio: f32,
    pub mean_saturation: f32,
    pub classical_wb_hint: ClassicalHint,
}

#[derive(Clone, Debug, Serialize)]
pub struct ClassicalHint {
    pub temperature: f32,
    pub tint: f32,
    pub exposure: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub dehaze: f32,
    pub wb_confidence: f32,
}

#[derive(Clone, Debug)]
pub struct AiGradeResult {
    pub params: AdjustmentParams,
    pub summary: String,
    pub diagnosis: String,
    pub warnings: Vec<String>,
}

/// Zero-dependency RFC 4648 standard Base64 encoder.
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let (chunks, rem) = input.as_chunks::<3>();
    for c in chunks {
        let n = ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | (c[2] as u32);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
    }
    match rem.len() {
        1 => {
            let n = (rem[0] as u32) << 16;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

/// Encodes a privacy-safe downsampled JPEG (`<= max_edge`, zero EXIF/GPS metadata) as a data URL.
pub fn encode_proxy_jpeg_data_url(
    frame: &DecodedFrame,
    max_edge: u32,
    quality: u8,
) -> Result<String, AdjustError> {
    let proxy = downsample_frame_for_drag(frame, max_edge.clamp(256, 1280));
    let n = (proxy.width as usize) * (proxy.height as usize);
    let mut rgb = Vec::with_capacity(n * 3);
    for px in proxy.bgra_pixels.as_chunks::<4>().0 {
        rgb.push(px[2]);
        rgb.push(px[1]);
        rgb.push(px[0]);
    }
    let mut jpeg_bytes = Cursor::new(Vec::with_capacity(64 * 1024));
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(
        &mut jpeg_bytes,
        quality.clamp(65, 92),
    );
    enc.encode(
        &rgb,
        proxy.width,
        proxy.height,
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|_| AdjustError::InvalidFrame("编码 AI 预览 JPEG 失败"))?;

    let b64 = base64_encode(jpeg_bytes.get_ref());
    Ok(format!("data:image/jpeg;base64,{b64}"))
}

fn compute_clip_and_percentiles(frame: &DecodedFrame) -> ([f32; 5], f32, f32) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w == 0 || h == 0 {
        return ([0.0; 5], 0.0, 0.0);
    }
    let step = (w.max(h) / 192).max(1);
    let mut lumas = Vec::with_capacity((w / step + 1) * (h / step + 1));
    let mut hi_clip = 0u32;
    let mut lo_clip = 0u32;
    let mut total = 0u32;
    for y in (0..h).step_by(step) {
        for x in (0..w).step_by(step) {
            let idx = (y * w + x) * 4;
            let b = frame.bgra_pixels[idx];
            let g = frame.bgra_pixels[idx + 1];
            let r = frame.bgra_pixels[idx + 2];
            if r >= 250 || g >= 250 || b >= 250 {
                hi_clip += 1;
            }
            if r <= 5 && g <= 5 && b <= 5 {
                lo_clip += 1;
            }
            let y_s = luma_rec709(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
            lumas.push(y_s);
            total += 1;
        }
    }
    lumas.sort_unstable_by(f32::total_cmp);
    let pct = |p: usize| -> f32 {
        if lumas.is_empty() {
            0.0
        } else {
            let v = lumas[((lumas.len() - 1) * p / 100).min(lumas.len() - 1)];
            (v * 1000.0).round() / 1000.0
        }
    };
    let inv = 1.0 / total.max(1) as f32;
    (
        [pct(1), pct(5), pct(50), pct(95), pct(99)],
        ((hi_clip as f32 * inv) * 1000.0).round() / 1000.0,
        ((lo_clip as f32 * inv) * 1000.0).round() / 1000.0,
    )
}

/// Builds the objective telemetry summary fed alongside the image so the VLM never guesses blindly.
pub fn build_image_telemetry(
    frame: &DecodedFrame,
    is_raw_source: bool,
) -> Result<ImageTelemetry, AdjustError> {
    let report = auto_adjust(
        frame,
        &AutoContext {
            is_raw_source,
            ..Default::default()
        },
    )?;
    let features = extract_content_features(frame);
    let (pcts, hi_clip, lo_clip) = compute_clip_and_percentiles(frame);
    let r3 = |v: f32| (v * 1000.0).round() / 1000.0;

    Ok(ImageTelemetry {
        orig_width: frame.orig_width,
        orig_height: frame.orig_height,
        is_raw_source,
        scene_class: format!("{:?}", report.scene_class),
        luma_percentiles: pcts,
        highlight_clip_ratio: hi_clip,
        shadow_clip_ratio: lo_clip,
        haze_score: r3(report.haze_score),
        dynamic_range_stops: (report.dynamic_range_stops * 10.0).round() / 10.0,
        skin_ratio: r3(features.skin_ratio),
        sky_ratio: r3(features.sky_ratio),
        foliage_ratio: r3(features.foliage_ratio),
        mean_saturation: r3(features.mean_sat),
        classical_wb_hint: ClassicalHint {
            temperature: report.params.temperature,
            tint: report.params.tint,
            exposure: report.params.exposure,
            highlights: report.params.highlights,
            shadows: report.params.shadows,
            dehaze: report.params.dehaze,
            wb_confidence: r3(report.wb_confidence),
        },
    })
}

/// Builds a minimal 1-token connectivity check payload for the Settings "Test Connection" button.
pub fn build_openai_ping_request(model: &str) -> Vec<u8> {
    let body = json!({
        "model": model.trim(),
        "max_tokens": 8,
        "messages": [
            { "role": "user", "content": "Reply OK" }
        ]
    });
    serde_json::to_vec(&body).unwrap_or_default()
}

/// Builds an OpenAI `/chat/completions` Vision JSON request payload ready for WinHTTP POST.
pub fn build_openai_vision_request(
    model: &str,
    frame: &DecodedFrame,
    is_raw_source: bool,
    style_hint: &str,
) -> Result<Vec<u8>, AdjustError> {
    let telemetry = build_image_telemetry(frame, is_raw_source)?;
    let data_url = encode_proxy_jpeg_data_url(frame, 1024, 84)?;

    let telemetry_str = serde_json::to_string_pretty(&telemetry).unwrap_or_default();
    let user_goal = if style_hint.trim().is_empty() {
        "请对这张照片做专业、自然、克制的自动精修（保护肤色和高光细节）。"
    } else {
        style_hint.trim()
    };

    let user_text = format!(
        "【用户调色目标】\n{user_goal}\n\n【客观测光体检单 telemetry】\n{telemetry_str}\n\n请仔细看图并对照体检单，直接返回严格合法的 JSON（不要输出 JSON 以外的解释文字）。"
    );

    let body = json!({
        "model": model.trim(),
        "temperature": 0.25,
        "max_tokens": 1400,
        "messages": [
            {
                "role": "system",
                "content": COLORIST_SYSTEM_PROMPT
            },
            {
                "role": "user",
                "content": [
                    {
                        "type": "text",
                        "text": user_text
                    },
                    {
                        "type": "image_url",
                        "image_url": {
                            "url": data_url,
                            "detail": "high"
                        }
                    }
                ]
            }
        ]
    });

    serde_json::to_vec(&body).map_err(|_| AdjustError::InvalidFrame("序列化 OpenAI 请求体失败"))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawAiEnvelope {
    diagnosis: String,
    summary: String,
    params: RawAiParams,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawAiHsl {
    red: Option<HslBand>,
    orange: Option<HslBand>,
    yellow: Option<HslBand>,
    green: Option<HslBand>,
    aqua: Option<HslBand>,
    blue: Option<HslBand>,
    purple: Option<HslBand>,
    magenta: Option<HslBand>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawAiParams {
    temperature: f32,
    tint: f32,
    exposure: f32,
    contrast: f32,
    highlights: f32,
    shadows: f32,
    whites: f32,
    blacks: f32,
    clarity: f32,
    dehaze: f32,
    sharpen: f32,
    vignette: f32,
    vibrance: f32,
    saturation: f32,
    local_tone_fusion: f32,
    hsl: RawAiHsl,
    tone_curve_luma: Option<Vec<[f32; 2]>>,
    split_toning: Option<SplitToningParams>,
    film_id: String,
    film_strength: Option<f32>,
    film_ai_adapt: Option<f32>,
    film_skin_protect: Option<f32>,
    film_grain: Option<f32>,
    film_halation: Option<f32>,
    film_bloom: Option<f32>,
}

/// Extracts the outermost balanced JSON object from raw model output (strips `<think>`, markdown fences, etc.).
pub fn extract_json_object(raw: &str) -> Option<&str> {
    // Strip reasoning tags like <think>...</think> if present
    let cleaned = if let Some(end_think) = raw.rfind("</think>") {
        &raw[end_think + "</think>".len()..]
    } else {
        raw
    };
    let start = cleaned.find('{')?;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escape = false;
    for (rel_idx, ch) in cleaned[start..].char_indices() {
        if in_str {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&cleaned[start..=start + rel_idx]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Extracts the assistant message text from an OpenAI `/chat/completions` HTTP response body.
pub fn extract_openai_assistant_text(http_status: u16, raw_body: &str) -> Result<String, String> {
    if !(200..300).contains(&http_status) {
        let api_msg = serde_json::from_str::<Value>(raw_body)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| raw_body.chars().take(180).collect());
        let friendly = match http_status {
            401 => "API Key 无效或未授权 (401)",
            402 => "账户余额不足 (402)，请前往服务商后台充值或切换模型",
            403 => "账号无权访问该视觉模型 (403)",
            404 => "接口地址或模型名称不存在 (404)",
            429 => "请求频率超限或额度不足 (429)",
            500..=599 => "云端模型服务暂时不可用 (5xx)",
            _ => "模型接口返回错误",
        };
        return Err(format!("{friendly}：{api_msg}"));
    }

    let root: Value =
        serde_json::from_str(raw_body).map_err(|e| format!("模型响应不是合法 JSON: {e}"))?;
    let content = root
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .ok_or_else(|| "响应缺少 choices[0].message.content 字段".to_string())?;

    if let Some(s) = content.as_str() {
        return Ok(s.to_string());
    }
    if let Some(parts) = content.as_array() {
        let joined: String = parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");
        if !joined.is_empty() {
            return Ok(joined);
        }
    }
    Err("无法从模型响应中提取文本内容".to_string())
}

/// Parses OpenAI Vision JSON output into `AdjustmentParams` and runs a deterministic
/// `CandidateVerifier` guardrail (fast 160px test-render clipping check so AI never ruins a photo!).
pub fn parse_and_verify_ai_response(
    http_status: u16,
    raw_body: &str,
    source_frame: &DecodedFrame,
) -> Result<AiGradeResult, String> {
    let assistant_text = extract_openai_assistant_text(http_status, raw_body)?;
    let json_slice = extract_json_object(&assistant_text)
        .ok_or_else(|| "模型未返回合法的 JSON 调色参数对象".to_string())?;

    let env: RawAiEnvelope = serde_json::from_str(json_slice)
        .map_err(|e| format!("解析调色参数 JSON 失败: {e}"))?;

    let mut params = AdjustmentParams {
        temperature: env.params.temperature,
        tint: env.params.tint,
        exposure: env.params.exposure,
        contrast: env.params.contrast,
        highlights: env.params.highlights,
        shadows: env.params.shadows,
        whites: env.params.whites,
        blacks: env.params.blacks,
        clarity: env.params.clarity,
        dehaze: env.params.dehaze,
        sharpen: env.params.sharpen,
        vignette: env.params.vignette,
        vibrance: env.params.vibrance,
        saturation: env.params.saturation,
        local_tone_fusion: env.params.local_tone_fusion,
        ..Default::default()
    };

    if let Some(b) = env.params.hsl.red {
        params.hsl.red = b;
    }
    if let Some(b) = env.params.hsl.orange {
        params.hsl.orange = b;
    }
    if let Some(b) = env.params.hsl.yellow {
        params.hsl.yellow = b;
    }
    if let Some(b) = env.params.hsl.green {
        params.hsl.green = b;
    }
    if let Some(b) = env.params.hsl.aqua {
        params.hsl.aqua = b;
    }
    if let Some(b) = env.params.hsl.blue {
        params.hsl.blue = b;
    }
    if let Some(b) = env.params.hsl.purple {
        params.hsl.purple = b;
    }
    if let Some(b) = env.params.hsl.magenta {
        params.hsl.magenta = b;
    }

    if let Some(pts) = env.params.tone_curve_luma {
        let converted: Vec<CurvePoint> = pts
            .into_iter()
            .map(|[x, y]| {
                // Accept either 0..255 (prompt contract) or 0..1 normalized coordinates
                let nx = if x > 1.5 { x / 255.0 } else { x };
                let ny = if y > 1.5 { y / 255.0 } else { y };
                CurvePoint::new(nx, ny)
            })
            .collect();
        if converted.len() >= 2 {
            params.tone_curve = ToneCurveParams {
                luma: converted,
                ..Default::default()
            };
        }
    }

    if let Some(st) = env.params.split_toning {
        params.split_toning = st;
    }

    let mut warnings = Vec::new();
    let requested_film = env.params.film_id.trim();
    if !requested_film.is_empty() {
        if let Some(stock) = crate::film_catalog::find_builtin_film(requested_film) {
            params.film_id = stock.id.to_string();
            params.enabled_film = true;
            params.film_strength = env.params.film_strength.unwrap_or(stock.default_strength);
            params.film_ai_adapt = env.params.film_ai_adapt.unwrap_or(0.75);
            params.film_skin_protect = env
                .params
                .film_skin_protect
                .unwrap_or(stock.default_skin_protect);
            params.film_grain = env.params.film_grain.unwrap_or(stock.default_grain);
            params.film_grain_size = stock.default_grain_size;
            params.film_halation = env.params.film_halation.unwrap_or(stock.default_halation);
            params.film_bloom = env.params.film_bloom.unwrap_or(stock.default_bloom);
        } else {
            warnings.push(format!("已忽略未知胶片 ID: {requested_film}"));
        }
    }

    params = params.clamped();

    // Deterministic CandidateVerifier guardrail (LookLift verifier.py pattern):
    // Fast 160px trial render verifies AI didn't blow out highlights or crush shadows!
    let tiny = downsample_frame_for_drag(source_frame, 160);
    let (_, orig_hi, orig_lo) = compute_clip_and_percentiles(&tiny);
    if let Ok(trial) = apply_adjustments(&tiny, &params, RenderQuality::Preview, None) {
        let (_, new_hi, new_lo) = compute_clip_and_percentiles(&trial);
        if new_hi - orig_hi > 0.06 {
            // Softly pull back aggressive exposure/whites to protect highlights
            if params.exposure > 0.0 {
                params.exposure *= 0.68;
            }
            if params.whites > 0.0 {
                params.whites *= 0.65;
            }
            params.highlights = (params.highlights - 12.0).clamp(-100.0, 100.0);
            warnings.push("护栏已自动收敛高光防止过曝".to_string());
        }
        if new_lo - orig_lo > 0.08 {
            if params.exposure < 0.0 {
                params.exposure *= 0.68;
            }
            if params.blacks < 0.0 {
                params.blacks *= 0.65;
            }
            params.shadows = (params.shadows + 10.0).clamp(-100.0, 100.0);
            warnings.push("护栏已自动收敛暗部防止死黑".to_string());
        }
        params = params.clamped();
    }

    let summary = if env.summary.trim().is_empty() {
        "AI 视觉模型已完成智能调色".to_string()
    } else {
        env.summary.trim().to_string()
    };

    Ok(AiGradeResult {
        params,
        summary,
        diagnosis: env.diagnosis.trim().to_string(),
        warnings,
    })
}
