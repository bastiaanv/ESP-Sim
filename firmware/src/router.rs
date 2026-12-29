//! Unified command router shared by the HTTP server (`http.rs`) and the
//! optional JSON-Lines USB Serial/JTAG bridge (`usb.rs`).
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::OnceLock;

use esp_idf_sys as sys;
use espsim_protocol::CommandRoute;

use crate::config::{
    self, active_chip, pump_compiled, pump_name, ESPSIM_BUILD_EPOCH, ESPSIM_TZ, PUMP_DANA,
    PUMP_MEDTRUM, PUMP_NONE, PUMP_POD, PUMP_TANDEM, PUMP_YPSO,
};
use crate::json_util;
use crate::store;

static BOOT_PUMP: OnceLock<u8> = OnceLock::new();

pub fn set_boot_pump(pump: u8) {
    let _ = BOOT_PUMP.set(pump);
}

pub fn boot_pump() -> u8 {
    BOOT_PUMP.get().copied().unwrap_or_else(store::load_pump)
}

#[derive(Debug)]
pub enum RouteResponse {
    Json(String),
    Text { body: String, next_log: Option<u32> },
    Error { status: u16, message: String },
}

#[derive(Debug, Default)]
pub struct RouteQuery {
    pub since: u32,
    pub before: u16,
    pub max: usize,
}

fn err(status: u16, msg: impl Into<String>) -> RouteResponse {
    RouteResponse::Error {
        status,
        message: msg.into(),
    }
}

fn handle_pump_select(body: &str) -> RouteResponse {
    let Some(v) = json_util::parse_json_obj(body) else {
        return err(400, "bad json");
    };
    let Some(pump_i) = json_util::j_i64(&v, "pump") else {
        return err(400, "missing pump");
    };
    if !(i64::from(PUMP_POD)..=i64::from(PUMP_DANA)).contains(&pump_i)
        && pump_i != i64::from(PUMP_NONE)
    {
        return err(
            400,
            "pump is 0 (Omnipod pod), 1 (YpsoPump), 2 (Medtrum base), 3 (Tandem pump), 4 (Dana-i) or 255 (No pump)",
        );
    }
    let pump = pump_i as u8;
    if !pump_compiled(pump) {
        return err(
            400,
            format!("{} is not compiled into this firmware", pump_name(pump)),
        );
    }
    let fresh = json_util::j_bool(&v, "fresh").unwrap_or(false);
    let bp = boot_pump();

    match pump {
        PUMP_YPSO => {
            let fw = json_util::j_i64(&v, "fw").unwrap_or(-1);
            if !(0..5).contains(&fw) {
                return err(400, "fw is 0 to 4");
            }
            if let Err(msg) = crate::ypso_app::prepare_select(fw as u8, fresh) {
                return err(400, msg);
            }
        }
        PUMP_POD =>
        {
            #[cfg(feature = "pump-dash")]
            if let Some(pt) = json_util::j_i64(&v, "podType") {
                if pt == 0 || pt == 1 {
                    let want = if pt == 1 {
                        if !cfg!(feature = "pump-o5") {
                            return err(400, "Omnipod 5 is not compiled into this firmware");
                        }
                        espsim_dashpod::DashPodType::O5
                    } else {
                        espsim_dashpod::DashPodType::Dash
                    };
                    crate::pod_app::select_type(want, bp == PUMP_YPSO || fresh);
                }
            }
        }
        _ => {}
    }

    if pump != bp && bp != PUMP_NONE {
        crate::ble::forget_half(false, pump_name(bp));
    }
    store::save_pump(pump);
    crate::http::restart_soon();
    RouteResponse::Json("{\"restarting\":true}".to_string())
}

pub fn save_wifi_from_body(body: &str) -> Result<(), String> {
    let v = json_util::parse_json_obj(body)
        .ok_or_else(|| "want {\"ssid\": ..., \"password\": ...}".to_string())?;
    let ssid = json_util::j_str(&v, "ssid")
        .ok_or_else(|| "want {\"ssid\": ..., \"password\": ...}".to_string())?;
    let pass = json_util::j_str(&v, "password").unwrap_or("");
    if !ssid.is_empty() && !pass.is_empty() && pass.len() < 8 {
        return Err("a WPA2 password has at least 8 characters".to_string());
    }
    store::save_wifi(ssid, pass);
    Ok(())
}

fn settings_status_json() -> String {
    let (saved_ssid, _) = store::load_wifi().unwrap_or_default();
    let ap = crate::wifi::ap_active();
    let (ap_ssid, ap_pass) = if ap {
        crate::wifi::ap_credentials()
    } else {
        (String::new(), String::new())
    };
    let (_, ip) = crate::wifi::net_status();
    let clock = json_util::format_local_clock();
    let (_ver, built, size) = crate::remote::firmware_version_info();
    let idf = unsafe {
        std::ffi::CStr::from_ptr(sys::esp_get_idf_version())
            .to_string_lossy()
            .into_owned()
    };
    let target = active_chip().as_str();
    let pump = store::load_pump();
    let p_name = pump_name(pump);

    let (heap_free, heap_min, heap_block, psram_free, psram_total) = unsafe {
        let internal = sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT;
        (
            sys::heap_caps_get_free_size(internal),
            sys::heap_caps_get_minimum_free_size(internal),
            sys::heap_caps_get_largest_free_block(internal),
            sys::heap_caps_get_free_size(sys::MALLOC_CAP_SPIRAM),
            sys::heap_caps_get_total_size(sys::MALLOC_CAP_SPIRAM),
        )
    };

    let _ = ESPSIM_BUILD_EPOCH;
    format!(
        "{{\"wifi\":{{\"ssid\":{},\"joined\":{}}},\
         \"ap\":{{\"active\":{},\"ssid\":{},\"password\":{}}},\
         \"ip\":{},\"clock\":{},\"tz\":{},\
         \"firmware\":{{\"built\":{},\"idf\":{},\"target\":{},\"size\":{}}},\
         \"pump\":{},\"pumpName\":{},\
         \"memory\":{{\"free\":{},\"minFree\":{},\"largestBlock\":{},\"psramFree\":{},\"psramTotal\":{}}}}}",
        json_util::json_escape(&saved_ssid),
        crate::wifi::sta_joined(),
        ap,
        json_util::json_escape(&ap_ssid),
        json_util::json_escape(&ap_pass),
        json_util::json_escape(&ip),
        json_util::json_escape(&clock),
        json_util::json_escape(ESPSIM_TZ),
        json_util::json_escape(&built),
        json_util::json_escape(&idf),
        json_util::json_escape(target),
        size,
        pump,
        json_util::json_escape(p_name),
        heap_free,
        heap_min,
        heap_block,
        psram_free,
        psram_total,
    )
}

fn tz_json() -> String {
    let tz = json_util::get_tz_env();
    format!("{{\"tz\":{}}}", json_util::json_escape(&tz))
}

fn valid_posix_tz(tz: &str) -> bool {
    !tz.is_empty()
        && tz.len() < 64
        && tz.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b',' | b'.' | b'/' | b':' | b'+' | b'-' | b'<' | b'>')
        })
}

pub fn handle_route(route: CommandRoute, body: &str, query: Option<RouteQuery>) -> RouteResponse {
    let q = query.unwrap_or_default();
    let bp = boot_pump();

    match route {
        CommandRoute::Capabilities => {
            let caps = config::build_capabilities();
            match serde_json::to_string(&caps) {
                Ok(s) => RouteResponse::Json(s),
                Err(_) => err(500, "failed to serialize capabilities"),
            }
        }
        CommandRoute::PodStatus => match crate::pod_app::status_json() {
            Some(s) => RouteResponse::Json(s),
            None => err(404, "the board is not a pod"),
        },
        CommandRoute::PodCommand => {
            if bp != PUMP_POD {
                return err(404, "the board is not a pod");
            }
            #[cfg(feature = "pump-dash")]
            {
                match crate::pod_app::command(body) {
                    Ok(s) => RouteResponse::Json(s),
                    Err(e) => err(400, e),
                }
            }
            #[cfg(not(feature = "pump-dash"))]
            {
                let _ = body;
                err(400, "Omnipod pod is not compiled into this firmware")
            }
        }
        CommandRoute::YpsoStatus => RouteResponse::Json(crate::ypso_app::status_json()),
        CommandRoute::YpsoCommand | CommandRoute::SettingsPump => {
            if body.contains("\"pumpSelect\"") {
                return handle_pump_select(body);
            }
            if bp != PUMP_YPSO {
                return err(400, "the board is not a YpsoPump");
            }
            match crate::ypso_app::command(body) {
                Ok(s) => RouteResponse::Json(s),
                Err(e) => err(400, e),
            }
        }
        CommandRoute::PatchStatus => {
            if bp != PUMP_MEDTRUM {
                return err(404, "the board is not a Medtrum base");
            }
            match crate::medtrum_app::status_json() {
                Some(s) => RouteResponse::Json(s),
                None => err(500, "medtrum not running"),
            }
        }
        CommandRoute::PatchCommand => {
            if bp != PUMP_MEDTRUM {
                return err(404, "the board is not a Medtrum base");
            }
            match crate::medtrum_app::command(body) {
                Ok(s) => RouteResponse::Json(s),
                Err(e) => err(400, e),
            }
        }
        CommandRoute::PatchLog => {
            if bp != PUMP_MEDTRUM {
                return err(404, "the board is not a Medtrum base");
            }
            match crate::medtrum_app::log_json(q.before, q.max) {
                Some(s) => RouteResponse::Json(s),
                None => err(500, "medtrum not running"),
            }
        }
        CommandRoute::TandemStatus => {
            if bp != PUMP_TANDEM {
                return err(404, "the board is not a Tandem pump");
            }
            match crate::tandem_app::status_json() {
                Some(s) => RouteResponse::Json(s),
                None => err(500, "tandem not running"),
            }
        }
        CommandRoute::TandemCommand => {
            if bp != PUMP_TANDEM {
                return err(404, "the board is not a Tandem pump");
            }
            match crate::tandem_app::command(body) {
                Ok(s) => RouteResponse::Json(s),
                Err(e) => err(400, e),
            }
        }
        CommandRoute::DanaStatus => {
            if bp != PUMP_DANA {
                return err(404, "the board is not a Dana-i");
            }
            match crate::dana_app::status_json() {
                Some(s) => RouteResponse::Json(s),
                None => err(500, "dana not running"),
            }
        }
        CommandRoute::DanaCommand => {
            if bp != PUMP_DANA {
                return err(404, "the board is not a Dana-i");
            }
            match crate::dana_app::command(body) {
                Ok(s) => RouteResponse::Json(s),
                Err(e) => err(400, e),
            }
        }
        CommandRoute::CgmStatus => RouteResponse::Json(crate::cgm_app::status_json()),
        CommandRoute::CgmCommand => match crate::cgm_app::command(body) {
            Ok(s) => RouteResponse::Json(s),
            Err(e) => err(400, e),
        },
        CommandRoute::SettingsStatus => RouteResponse::Json(settings_status_json()),
        CommandRoute::SettingsWifi => match save_wifi_from_body(body) {
            Ok(()) => {
                crate::http::restart_soon();
                RouteResponse::Json("{\"saved\":true,\"restarting\":true}".to_string())
            }
            Err(e) => err(400, e),
        },
        CommandRoute::SettingsForget => {
            store::save_wifi("", "");
            crate::http::restart_soon();
            RouteResponse::Json("{\"forgot\":true,\"restarting\":true}".to_string())
        }
        CommandRoute::SettingsReboot => {
            crate::http::restart_soon();
            RouteResponse::Json("{\"restarting\":true}".to_string())
        }
        CommandRoute::DeviceSettingsGet => match bp {
            PUMP_POD => match crate::pod_app::settings_json() {
                Some(s) => RouteResponse::Json(s),
                None => err(500, "pod not running"),
            },
            PUMP_YPSO => match crate::ypso_app::settings_json() {
                Some(s) => RouteResponse::Json(s),
                None => err(500, "ypso not running"),
            },
            PUMP_MEDTRUM => match crate::medtrum_app::settings_json() {
                Some(s) => RouteResponse::Json(s),
                None => err(500, "medtrum not running"),
            },
            PUMP_TANDEM => match crate::tandem_app::settings_json() {
                Some(s) => RouteResponse::Json(s),
                None => err(500, "tandem not running"),
            },
            PUMP_DANA => match crate::dana_app::settings_json() {
                Some(s) => RouteResponse::Json(s),
                None => err(500, "dana not running"),
            },
            _ => RouteResponse::Json("{\"device\":\"none\",\"settings\":[]}".to_string()),
        },
        CommandRoute::DeviceSettingsSet => {
            let res = match bp {
                PUMP_POD => crate::pod_app::set_settings(body),
                PUMP_YPSO => crate::ypso_app::set_settings(body),
                PUMP_MEDTRUM => crate::medtrum_app::set_settings(body),
                PUMP_TANDEM => crate::tandem_app::set_settings(body),
                PUMP_DANA => crate::dana_app::set_settings(body),
                _ => return err(400, "no pump is active"),
            };
            match res {
                Ok(s) => RouteResponse::Json(s),
                Err(e) => err(400, e),
            }
        }
        CommandRoute::BoardIdentify => match crate::identify::command(body) {
            Ok(s) => RouteResponse::Json(s),
            Err(e) => err(400, e),
        },
        CommandRoute::TzGet => RouteResponse::Json(tz_json()),
        CommandRoute::TzSet => {
            let Some(v) = json_util::parse_json_obj(body) else {
                return err(400, "want {\"tz\": \"<POSIX TZ>\"}");
            };
            let Some(tz) = json_util::j_str(&v, "tz") else {
                return err(400, "want {\"tz\": \"<POSIX TZ>\"}");
            };
            if !valid_posix_tz(tz) {
                return err(400, "not a POSIX TZ");
            }
            if json_util::get_tz_env() != tz {
                store::save_tz(tz);
                json_util::set_tz_env(tz);
                log::info!("router: time zone now {tz}");
            }
            RouteResponse::Json(tz_json())
        }
        CommandRoute::LogRead => {
            let (next, bytes) = crate::remote::read_log_since(q.since);
            RouteResponse::Text {
                body: String::from_utf8_lossy(&bytes).into_owned(),
                next_log: Some(next),
            }
        }
        CommandRoute::Hello | CommandRoute::Unknown => err(404, "not found"),
    }
}
