//! Windows Imaging Component (WIC) hardware decoder for `.heic` / `.hif` (zero external C++ DLLs).

use std::path::Path;

use crate::{CodecError, DecodedFrame};

#[cfg(windows)]
pub fn decode_heif_wic(path: &Path) -> Result<DecodedFrame, CodecError> {
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Arc;
    use windows::Win32::Foundation::GENERIC_READ;
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
        WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::core::PCWSTR;

    use crate::{ColorSpaceInfo, DecodeSource};

    const WINCODEC_ERR_COMPONENTNOTFOUND: i32 = 0x8898_2F50_u32 as i32;

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;

        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let decoder = match factory.CreateDecoderFromFilename(
            PCWSTR(wide.as_ptr()),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        ) {
            Ok(d) => d,
            Err(e) if e.code().0 == WINCODEC_ERR_COMPONENTNOTFOUND => {
                return Err(CodecError::MissingSystemHevcCodec);
            }
            Err(e) => return Err(CodecError::DecodeFailed(e.to_string())),
        };

        let frame = decoder
            .GetFrame(0)
            .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;

        let mut width = 0u32;
        let mut height = 0u32;
        frame
            .GetSize(&mut width, &mut height)
            .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;

        let converter = factory
            .CreateFormatConverter()
            .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;

        let stride = width
            .checked_mul(4)
            .ok_or_else(|| CodecError::DecodeFailed("WIC 尺寸溢出".into()))?;
        let total = (stride as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| CodecError::DecodeFailed("WIC 缓冲区溢出".into()))?;
        let mut bgra = vec![0u8; total];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut bgra)
            .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;

        Ok(DecodedFrame {
            width,
            height,
            orig_width: width,
            orig_height: height,
            bgra_pixels: Arc::new(bgra),
            source: DecodeSource::Raster,
            color_space: ColorSpaceInfo::Srgb,
        })
    }
}

#[cfg(not(windows))]
pub fn decode_heif_wic(_path: &Path) -> Result<DecodedFrame, CodecError> {
    Err(CodecError::MissingSystemHevcCodec)
}
