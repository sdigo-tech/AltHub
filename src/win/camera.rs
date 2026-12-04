//! Read webcam control ranges via Media Foundation (no preview, no stream started).

use super::take_pwstr;
use anyhow::Result;
use serde::Serialize;
use windows::core::{Interface, PWSTR};
use windows::Win32::Media::DirectShow::*;
use windows::Win32::Media::MediaFoundation::*;

#[derive(Serialize, Debug, Clone)]
pub struct Control {
    pub name: &'static str,
    pub min: i32,
    pub max: i32,
    pub step: i32,
    pub default: i32,
    pub current: Option<i32>,
    pub supports_auto: bool,
    pub supports_manual: bool,
    pub mode: Option<&'static str>,
}

#[derive(Serialize, Debug, Clone)]
pub struct Camera {
    pub name: String,
    pub symbolic_link: String,
    pub controls: Vec<Control>,
    pub note: Option<String>,
}

const CAMERA_CONTROLS: &[(&str, CameraControlProperty)] = &[
    ("パン", CameraControl_Pan),
    ("チルト", CameraControl_Tilt),
    ("ロール", CameraControl_Roll),
    ("ズーム", CameraControl_Zoom),
    ("露出", CameraControl_Exposure),
    ("絞り", CameraControl_Iris),
    ("フォーカス", CameraControl_Focus),
];

const PROC_AMP: &[(&str, VideoProcAmpProperty)] = &[
    ("明るさ", VideoProcAmp_Brightness),
    ("コントラスト", VideoProcAmp_Contrast),
    ("色相", VideoProcAmp_Hue),
    ("彩度", VideoProcAmp_Saturation),
    ("シャープネス", VideoProcAmp_Sharpness),
    ("ガンマ", VideoProcAmp_Gamma),
    ("カラー", VideoProcAmp_ColorEnable),
    ("ホワイトバランス", VideoProcAmp_WhiteBalance),
    ("逆光補正", VideoProcAmp_BacklightCompensation),
    ("ゲイン", VideoProcAmp_Gain),
];

fn mode(flags: i32) -> Option<&'static str> {
    if flags & 1 != 0 {
        Some("自動")
    } else if flags & 2 != 0 {
        Some("手動")
    } else {
        None
    }
}

/// MFStartup/MFShutdown pair that also shuts down on early returns.
struct MfSession;

impl MfSession {
    fn start() -> Result<Self> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL)? };
        Ok(MfSession)
    }
}

impl Drop for MfSession {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

pub fn list() -> Result<Vec<Camera>> {
    super::com_init();
    let mut out = Vec::new();
    unsafe {
        let _mf = MfSession::start()?;
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.ok_or_else(|| anyhow::anyhow!("属性を作れません"))?;
        attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
        let mut pp: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFEnumDeviceSources(&attrs, &mut pp, &mut count)?;
        for i in 0..count as usize {
            let slot = std::ptr::read(pp.add(i));
            let Some(act) = slot else { continue };
            out.push(read_camera(&act));
        }
        if !pp.is_null() {
            windows::Win32::System::Com::CoTaskMemFree(Some(pp as *const _));
        }
    }
    Ok(out)
}

/// Camera names only. Does not open the camera, so it is safe while another app uses it.
pub fn names() -> Result<Vec<String>> {
    super::com_init();
    let mut out = Vec::new();
    unsafe {
        let _mf = MfSession::start()?;
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.ok_or_else(|| anyhow::anyhow!("属性を作れません"))?;
        attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
        let mut pp: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFEnumDeviceSources(&attrs, &mut pp, &mut count)?;
        for i in 0..count as usize {
            if let Some(act) = std::ptr::read(pp.add(i)) {
                out.push(get_string(&act, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME));
            }
        }
        if !pp.is_null() {
            windows::Win32::System::Com::CoTaskMemFree(Some(pp as *const _));
        }
    }
    Ok(out)
}

unsafe fn get_string(act: &IMFActivate, key: &windows::core::GUID) -> String {
    let mut p = PWSTR::null();
    let mut len = 0u32;
    if act.GetAllocatedString(key, &mut p, &mut len).is_ok() {
        take_pwstr(p)
    } else {
        String::new()
    }
}

unsafe fn read_camera(act: &IMFActivate) -> Camera {
    let name = get_string(act, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME);
    let symbolic_link = get_string(act, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK);
    let mut cam = Camera { name, symbolic_link, controls: vec![], note: None };
    let source: IMFMediaSource = match act.ActivateObject() {
        Ok(s) => s,
        Err(e) => {
            cam.note = Some(format!("開けません。ほかのアプリが使っている可能性があります：{}", e.message()));
            return cam;
        }
    };
    if let Ok(cc) = source.cast::<IAMCameraControl>() {
        for (n, prop) in CAMERA_CONTROLS {
            let (mut min, mut max, mut step, mut def, mut caps) = (0, 0, 0, 0, 0);
            if cc.GetRange(prop.0, &mut min, &mut max, &mut step, &mut def, &mut caps).is_ok() {
                let (mut v, mut f) = (0, 0);
                let cur = cc.Get(prop.0, &mut v, &mut f).ok().map(|_| v);
                cam.controls.push(Control {
                    name: n,
                    min,
                    max,
                    step,
                    default: def,
                    current: cur,
                    supports_auto: caps & 1 != 0,
                    supports_manual: caps & 2 != 0,
                    mode: if cur.is_some() { mode(f) } else { None },
                });
            }
        }
    }
    if let Ok(pa) = source.cast::<IAMVideoProcAmp>() {
        for (n, prop) in PROC_AMP {
            let (mut min, mut max, mut step, mut def, mut caps) = (0, 0, 0, 0, 0);
            if pa.GetRange(prop.0, &mut min, &mut max, &mut step, &mut def, &mut caps).is_ok() {
                let (mut v, mut f) = (0, 0);
                let cur = pa.Get(prop.0, &mut v, &mut f).ok().map(|_| v);
                cam.controls.push(Control {
                    name: n,
                    min,
                    max,
                    step,
                    default: def,
                    current: cur,
                    supports_auto: caps & 1 != 0,
                    supports_manual: caps & 2 != 0,
                    mode: if cur.is_some() { mode(f) } else { None },
                });
            }
        }
    }
    let _ = source.Shutdown();
    let _ = act.ShutdownObject();
    cam
}
