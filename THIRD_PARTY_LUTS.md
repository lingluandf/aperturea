# Third-Party Film LUTs, Optical Algorithms & Open-Source Models

LumaView includes carefully audited open-source assets and algorithms with full attribution:

## 1. Embedded Physical Film 3D LUTs (`crates/adjust/assets/film_luts_21.bin`)

Rebuilt from open physical spectral film measurements in [grmod-origin-luts](https://github.com/sjclijie/grmod-origin-luts) (sRGB-in / sRGB-out, quantized to 21³ 16-bit tetrahedral LUTs):

### CC BY-SA 4.0 (Upstream: [spektrafilm](https://github.com/andreavolpato/spektrafilm) by Andrea Volpato)
- `kodak-2383` (`vision3-250d-2383-v1.cube` — Kodak Vision3 250D printed on Kodak 2383)
- `cinestill-800t` (`vision3-500t-supra-v1.cube` — Kodak Vision3 500T tungsten base)
- `kodak-portra-400` (`portra-400-endura-v1.cube` — Kodak Portra 400 on Endura)
- `kodak-gold-200` (`gold-200-premier-v1.cube` — Kodak Gold 200 on Premier)
- `kodak-ektar-100` (`ektar-100-edge-v1.cube` — Kodak Ektar 100 on Edge)
- `kodak-kodachrome-64` (`kodachrome-64-v1.cube` — Kodak Kodachrome 64)
- `fuji-pro-400h` (`pro-400h-crystal-v1.cube` — Fujifilm Pro 400H on Crystal Archive)
- `fuji-velvia-100` (`velvia-100-v1.cube` — Fujifilm Velvia 100)

### MIT License (Upstream: [spectral_film_lut](https://github.com/JanLohse/spectral_film_lut) by Jan Lohse)
- `kodak-aerocolor-iv` (`aerocolor-iv-v1.cube` — Kodak Aerocolor IV)
- `fuji-eterna-500t` (`eterna-500t-3523xd-v1.cube` — Fujifilm Eterna 500T on 3523XD)

## 2. Parametric Camera & Film Profiles (Original / MIT Reference Parameters)
- Original LumaView calibrated linear/OkLab profiles for: `kodak-trix-400`, `fuji-classic-chrome`, `fuji-classic-neg`, `fuji-acros-100`, `leica-m9-ccd`, `leica-monochrom`, `ricoh-gr-positive`, `ricoh-gr-negative`, `ricoh-gr-hibw`, and `pentax-harubeni`.
- Optical Halation PSF & 3-Octave Luminance-Dependent Film Grain models inspired by [proofgauge/halation](https://github.com/proofgauge/halation) (MIT License).

## 3. Optional On-Demand Local NPU / ONNX AI Models (Downloaded to `%APPDATA%\LumaView\models\`)
- **SegFormer-B0 (ADE20K 150 classes, FP16 ONNX)**: NVIDIA / `Xenova/segformer-b0-finetuned-ade-512-512` (MIT / Apache-2.0)
- **MediaPipe Selfie Multiclass (256x256 ONNX)**: Google MediaPipe / `FreeHugsForRobots/ps-skin-seg` (Apache-2.0)
- **Image-Adaptive 3D LUT (MIT-Adobe FiveK sRGB ONNX)**: Hui Zeng et al. / `square-zero-labs/image_adaptive_3dlut` (Apache-2.0)
